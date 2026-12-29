import { svelte } from '@sveltejs/vite-plugin-svelte'
import { defineConfig } from 'vite'

export default defineConfig({
  plugins: [svelte()],
  clearScreen: false,
  // The port is also in src-tauri/tauri.conf.json.
  server: { port: 5183, strictPort: true, watch: { ignored: ['**/src-tauri/**'] } },
  // The app always runs in WebView2.
  build: { target: 'chrome120' },
})
