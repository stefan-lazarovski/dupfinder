//! Shows files in one Explorer window, which is used again for the next file.

use std::ffi::OsString;
use std::io;
use std::os::windows::ffi::OsStringExt;
use std::os::windows::process::CommandExt;
use std::process::Command;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, TryRecvError, channel};
use std::sync::{Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
    IDispatch, IServiceProvider,
};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Shell::{
    Folder2, IShellBrowser, IShellFolderViewDual, IShellWindows, IWebBrowser2, SBSP_ABSOLUTE,
    SBSP_SAMEBROWSER, SHParseDisplayName, SID_STopLevelBrowser, SVSI_DESELECTOTHERS,
    SVSI_ENSUREVISIBLE, SVSI_FOCUSED, SVSI_SELECT, ShellWindows,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, FindWindowExW, GetMessageW, IsIconic, IsWindowVisible, MSG, PM_NOREMOVE,
    PeekMessageW, PostThreadMessageW, SW_RESTORE, SetForegroundWindow, ShowWindowAsync, WM_APP,
};
use windows::core::{BSTR, IUnknown, Interface, PCWSTR, Result, w};

/// How long Explorer may take to show a file, or to open a window.
const LIMIT: Duration = Duration::from_secs(3);
/// After this, Explorer is taken to be stuck. Longer than changing a window and then opening one.
const STUCK: Duration = Duration::from_secs(10);
const PAUSE: Duration = Duration::from_millis(30);

struct Request {
    file: Vec<u16>,
    done: Sender<io::Result<()>>,
}

/// The thread that talks to Explorer.
struct Worker {
    requests: Sender<Request>,
    thread: u32,
}

static WORKER: Mutex<Option<Worker>> = Mutex::new(None);

impl Worker {
    fn start() -> io::Result<Self> {
        let (requests, incoming) = channel();
        let (started, thread) = channel();
        thread::Builder::new()
            .name("explorer".into())
            .spawn(move || work(&incoming, &started))?;
        let thread = thread.recv().map_err(io::Error::other)?;
        Ok(Self { requests, thread })
    }

    /// Gives the request back if the thread has ended.
    fn send(&self, request: Request) -> std::result::Result<(), Request> {
        self.requests.send(request).map_err(|e| e.0)?;
        // SAFETY: takes no pointers, and accepts any thread id.
        let _ = unsafe { PostThreadMessageW(self.thread, WM_APP, WPARAM(0), LPARAM(0)) };
        Ok(())
    }
}

/// Selects the file in the window that was opened for the previous file, or in a new one. The
/// path must not have the prefix for long paths.
pub fn show(file: Vec<u16>) -> io::Result<()> {
    let (done, result) = channel();
    let request = Request {
        file: file.clone(),
        done,
    };
    {
        let mut worker = WORKER.lock().unwrap_or_else(PoisonError::into_inner);
        let unsent = match &*worker {
            Some(worker) => worker.send(request).err(),
            None => Some(request),
        };
        if let Some(request) = unsent {
            let new = Worker::start()?;
            // If this fails, `done` is gone, and the wait below ends.
            let _ = new.send(request);
            *worker = Some(new);
        }
    }
    match result.recv_timeout(STUCK) {
        Ok(result) => result,
        // A newer request replaced this one.
        Err(RecvTimeoutError::Disconnected) => Ok(()),
        Err(RecvTimeoutError::Timeout) => {
            // The next request gets a new thread.
            *WORKER.lock().unwrap_or_else(PoisonError::into_inner) = None;
            open(&file)
        }
    }
}

fn work(requests: &Receiver<Request>, started: &Sender<u32>) {
    let mut message = MSG::default();
    // SAFETY: this thread belongs to this module. It keeps COM until it ends. Some calls to
    // Explorer only work from a thread with a message queue, which PeekMessage creates.
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let _ = PeekMessageW(&mut message, None, 0, 0, PM_NOREMOVE);
        let _ = started.send(GetCurrentThreadId());
    }
    let mut window = None;
    // SAFETY: `message` is a valid place for the result.
    while unsafe { GetMessageW(&mut message, None, 0, 0) }.0 > 0 {
        // SAFETY: the message was just received.
        unsafe { DispatchMessageW(&message) };
        let mut request = match requests.try_recv() {
            Ok(request) => request,
            Err(TryRecvError::Empty) => continue,
            Err(TryRecvError::Disconnected) => return,
        };
        // Only the last of several quick clicks counts.
        while let Ok(newer) = requests.try_recv() {
            request = newer;
        }
        let shown = window
            .as_ref()
            .is_some_and(|window| show_in(window, &request.file).is_ok_and(|shown| shown));
        let result = if shown {
            Ok(())
        } else {
            open_and_find(&request.file).map(|new| window = new)
        };
        let _ = request.done.send(result);
    }
}

/// Opens a new window with the file selected.
fn open(file: &[u16]) -> io::Result<()> {
    // Explorer reads its arguments in its own way: the quotes go around the path only. A path
    // cannot contain quotes itself.
    let mut argument = OsString::from("/select,\"");
    argument.push(OsString::from_wide(file));
    argument.push("\"");
    Command::new("explorer.exe").raw_arg(argument).spawn()?;
    Ok(())
}

/// Opens a new window, and returns it if it can be found.
fn open_and_find(file: &[u16]) -> io::Result<Option<IWebBrowser2>> {
    // Without the list from before, a window of the user could be taken for the new one.
    let before = windows();
    open(file)?;
    let Ok(before) = before else {
        return Ok(None);
    };
    let (folder, _) = split(file);
    let started = Instant::now();
    while started.elapsed() < LIMIT {
        thread::sleep(PAUSE);
        for (id, window) in windows().unwrap_or_default() {
            let is_new = before.iter().all(|(old, _)| *old != id);
            if is_new && shows(&window, folder).unwrap_or(false) {
                // Explorer does not always select the file itself.
                let _ = show_in(&window, file);
                return Ok(Some(window));
            }
        }
    }
    Ok(None)
}

/// All Explorer tabs. The first value identifies a tab for as long as it is kept.
fn windows() -> Result<Vec<(IUnknown, IWebBrowser2)>> {
    let mut found = Vec::new();
    // SAFETY: plain COM calls on a thread that has set up COM.
    unsafe {
        let list: IShellWindows = CoCreateInstance(&ShellWindows, None, CLSCTX_ALL)?;
        for i in 0..list.Count()? {
            // A window can close at any time.
            if let Ok(item) = list.Item(&VARIANT::from(i))
                && let (Ok(id), Ok(window)) = (item.cast(), item.cast())
            {
                found.push((id, window));
            }
        }
    }
    Ok(found)
}

/// Splits a path into its folder and name. The root of a drive keeps its backslash.
fn split(file: &[u16]) -> (&[u16], &[u16]) {
    let slash = u16::from(b'\\');
    let Some(at) = file.iter().rposition(|&c| c == slash) else {
        return (&[], file);
    };
    let is_root = file[..at].last() == Some(&u16::from(b':'));
    (&file[..at + usize::from(is_root)], &file[at + 1..])
}

fn same_path(a: &[u16], b: &[u16]) -> bool {
    let lower = |path| String::from_utf16_lossy(path).to_lowercase();
    a == b || lower(a) == lower(b)
}

fn view(window: &IWebBrowser2) -> Result<IShellFolderViewDual> {
    // SAFETY: a plain COM call.
    unsafe { window.Document() }?.cast()
}

fn shows(window: &IWebBrowser2, folder: &[u16]) -> Result<bool> {
    let current = current_folder(window)?;
    // SAFETY: plain COM calls.
    let path = unsafe { current.Self_()?.Path() }?;
    Ok(same_path(&path, folder))
}

fn current_folder(window: &IWebBrowser2) -> Result<Folder2> {
    // SAFETY: a plain COM call.
    unsafe { view(window)?.Folder() }?.cast()
}

fn top_window(window: &IWebBrowser2) -> Result<HWND> {
    // SAFETY: a plain COM call.
    Ok(HWND(unsafe { window.HWND() }?.0 as _))
}

fn browser(window: &IWebBrowser2) -> Result<IShellBrowser> {
    // SAFETY: plain COM calls.
    unsafe {
        let services: IServiceProvider = window.cast()?;
        services.QueryService(&SID_STopLevelBrowser)
    }
}

/// Changes the folder. `Navigate2` would be simpler, but for network folders it shows a security
/// question and waits for the answer.
fn go_to(window: &IWebBrowser2, folder: &[u16]) -> Result<()> {
    let browser = browser(window)?;
    let folder: Vec<u16> = folder.iter().copied().chain([0]).collect();
    let mut id = std::ptr::null_mut();
    // SAFETY: the text ends with a zero. `id` is a valid place for the result, which is used
    // only if the call succeeds, and freed once.
    unsafe {
        SHParseDisplayName(PCWSTR(folder.as_ptr()), None, &mut id, 0, None)?;
        let result = browser.BrowseObject(id, SBSP_SAMEBROWSER | SBSP_ABSOLUTE);
        CoTaskMemFree(Some(id as _));
        result
    }
}

/// Whether the window is still open, with this tab in front.
fn is_in_front(window: &IWebBrowser2) -> Result<bool> {
    let top = top_window(window)?;
    // SAFETY: plain COM calls, and calls that accept any window handle, also of a closed window.
    unsafe {
        let tab = browser(window)?.GetWindow()?;
        // The first tab window is the one in front. Windows 10 has none.
        let front = FindWindowExW(Some(top), None, w!("ShellTabWindowClass"), None);
        Ok(IsWindowVisible(top).as_bool() && front.map_or(true, |front| front == tab))
    }
}

/// Whether the file is the only selected one.
fn is_selected(window: &IWebBrowser2, file: &[u16]) -> Result<bool> {
    // SAFETY: plain COM calls.
    unsafe {
        let selected = view(window)?.SelectedItems()?;
        if selected.Count()? != 1 {
            return Ok(false);
        }
        let path = selected.Item(&VARIANT::from(0))?.Path()?;
        Ok(same_path(&path, file))
    }
}

fn select(window: &IWebBrowser2, name: &[u16]) -> Result<()> {
    let flags = SVSI_SELECT.0 | SVSI_DESELECTOTHERS.0 | SVSI_ENSUREVISIBLE.0 | SVSI_FOCUSED.0;
    // SAFETY: plain COM calls. The values outlive them.
    unsafe {
        let item = current_folder(window)?.ParseName(&BSTR::from_wide(name))?;
        let item: IDispatch = item.cast()?;
        view(window)?.SelectItem(&VARIANT::from(item), flags)
    }
}

/// Shows the file in this window. Returns false if the window cannot be used.
fn show_in(window: &IWebBrowser2, file: &[u16]) -> Result<bool> {
    if !is_in_front(window)? {
        return Ok(false);
    }
    let (folder, name) = split(file);
    if !shows(window, folder)? {
        go_to(window, folder)?;
    }
    let started = Instant::now();
    // Calls can fail while the folder is loading.
    while !(shows(window, folder).unwrap_or(false)
        && select(window, name).is_ok()
        && is_selected(window, file).unwrap_or(false))
    {
        if started.elapsed() > LIMIT {
            return Ok(false);
        }
        thread::sleep(PAUSE);
    }
    let handle = top_window(window)?;
    // SAFETY: these accept any window handle.
    unsafe {
        if IsIconic(handle).as_bool() {
            let _ = ShowWindowAsync(handle, SW_RESTORE);
        }
        // Windows allows this because the user has just clicked in the app.
        let _ = SetForegroundWindow(handle);
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};

    use windows::Win32::UI::WindowsAndMessaging::{
        PostMessageW, SW_MINIMIZE, ShowWindow, WM_CLOSE, WM_COMMAND,
    };

    use super::*;

    #[test]
    fn splits_paths() {
        for (path, folder, name) in [
            (r"C:\Music\a.mp3", r"C:\Music", "a.mp3"),
            (r"C:\a.mp3", r"C:\", "a.mp3"),
            (r"\\nas\music\a.mp3", r"\\nas\music", "a.mp3"),
        ] {
            let wide = |text: &str| text.encode_utf16().collect::<Vec<u16>>();
            assert_eq!(split(&wide(path)), (&wide(folder)[..], &wide(name)[..]));
        }
    }

    fn wait(what: &str, mut ready: impl FnMut() -> bool) {
        let started = Instant::now();
        while !ready() {
            assert!(started.elapsed() < Duration::from_secs(8), "{what}");
            thread::sleep(PAUSE);
        }
    }

    /// Closes the test's windows and removes its folders, also after a failure.
    struct Desk {
        root: PathBuf,
        before: Vec<(IUnknown, IWebBrowser2)>,
        places: Vec<String>,
    }

    impl Desk {
        fn new_windows(&self) -> Vec<IWebBrowser2> {
            let is_new = |id: &IUnknown| self.before.iter().all(|(old, _)| old != id);
            let all = windows().unwrap().into_iter();
            // Explorer still lists a closed window while the worker remembers it.
            let is_open = |window: &IWebBrowser2| {
                top_window(window).is_ok_and(|top| unsafe { IsWindowVisible(top) }.as_bool())
            };
            let new = all.filter(|(id, _)| is_new(id)).map(|(_, w)| w);
            new.filter(is_open).collect()
        }

        /// Closes them like a user does. Windows that were there before stay open.
        fn close(&self) {
            let old: Vec<HWND> = self
                .before
                .iter()
                .flat_map(|(_, w)| top_window(w))
                .collect();
            for top in self.new_windows().iter().flat_map(top_window) {
                if !old.contains(&top) {
                    let _ = unsafe { PostMessageW(Some(top), WM_CLOSE, WPARAM(0), LPARAM(0)) };
                }
            }
        }
    }

    impl Drop for Desk {
        fn drop(&mut self) {
            self.close();
            thread::sleep(Duration::from_millis(500));
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    fn place(window: &IWebBrowser2) -> String {
        let path = current_folder(window).and_then(|f| unsafe { f.Self_()?.Path() });
        path.map(|path| path.to_string()).unwrap_or_default()
    }

    #[test]
    #[ignore = "opens Explorer windows; do not use the computer while it runs"]
    fn one_window_is_used_again() {
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.unwrap();
        let root = std::env::temp_dir().join(format!("dupfinder-explorer-{}", std::process::id()));
        let file = |folder: &str, name: &str| {
            let path = root.join(folder).join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, "x").unwrap();
            path
        };
        let files = [
            file("one", "a, #1 [x] 100%.mp3"),
            file("one", "夜の電車 & é.mp3"),
            file("two #2, 50%", "a, #1 [x] 100%.mp3"),
            file("青い灯台", "b.mp3"),
        ];
        // A long list, with the file at its end.
        for i in 0..3000 {
            file("many", &format!("{i:04}.mp3"));
        }
        let last = file("many", "zz.mp3");

        let before = windows().unwrap();
        let places = before.iter().map(|(_, w)| place(w)).collect();
        let desk = Desk {
            root: root.clone(),
            before,
            places,
        };
        let show = |path: &Path| {
            let started = Instant::now();
            crate::show_in_folder(path).unwrap();
            println!("{:.2} s", started.elapsed().as_secs_f32());
        };
        let wide = |path: &Path| -> Vec<u16> {
            use std::os::windows::ffi::OsStrExt;
            path.as_os_str().encode_wide().collect()
        };
        let check = |path: &Path, count: usize| {
            wait(&format!("{path:?} is not selected"), || {
                let windows = desk.new_windows();
                let selected = |w: &IWebBrowser2| is_selected(w, &wide(path)).unwrap_or(false);
                windows.len() == count && windows.iter().any(selected)
            });
        };

        for path in files.iter().chain([&last, &files[0]]) {
            show(path);
            check(path, 1);
        }

        println!("the long path prefix");
        let mut prefixed = OsString::from(r"\\?\");
        prefixed.push(&files[1]);
        show(Path::new(&prefixed));
        check(&files[1], 1);

        println!("a missing file");
        assert!(crate::show_in_folder(&root.join("gone").join("a.mp3")).is_err());
        assert!(crate::show_in_folder(&root.join("one").join("gone.mp3")).is_err());
        check(&files[1], 1);

        println!("minimised");
        let first = desk.new_windows().remove(0);
        let handle = top_window(&first).unwrap();
        let _ = unsafe { ShowWindow(handle, SW_MINIMIZE) };
        wait("not minimised", || unsafe { IsIconic(handle) }.as_bool());
        show(&files[2]);
        check(&files[2], 1);
        wait("still minimised", || !unsafe { IsIconic(handle) }.as_bool());

        println!("several quick clicks");
        thread::scope(|scope| {
            for path in &files {
                scope.spawn(|| crate::show_in_folder(path).unwrap());
                thread::sleep(Duration::from_millis(20));
            }
        });
        check(&files[3], 1);

        println!("another tab in front");
        // Explorer's own command for a new tab.
        let new_tab = WPARAM(0xA21B);
        unsafe {
            let tab = FindWindowExW(Some(handle), None, w!("ShellTabWindowClass"), None).unwrap();
            PostMessageW(Some(tab), WM_COMMAND, new_tab, LPARAM(0)).unwrap();
        }
        wait("no new tab", || desk.new_windows().len() == 2);
        wait("old tab in front", || !is_in_front(&first).unwrap());
        show(&files[0]);
        check(&files[0], 3);
        assert_eq!(place(&first), files[3].parent().unwrap().to_string_lossy());

        println!("closed");
        drop(first);
        desk.close();
        wait("not closed", || desk.new_windows().is_empty());
        show(&files[1]);
        check(&files[1], 1);
        show(&files[2]);
        check(&files[2], 1);

        let places: Vec<String> = desk.before.iter().map(|(_, w)| place(w)).collect();
        assert_eq!(places, desk.places, "a window of the user changed");
    }
}
