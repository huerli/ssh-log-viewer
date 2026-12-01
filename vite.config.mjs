import { defineConfig } from 'vite';
import { readFileSync } from 'node:fs';
const { version } = JSON.parse(readFileSync(new URL('./package.json', import.meta.url), 'utf8'));
export default defineConfig({
  root: 'ui',
  base: './',
  define: { __APP_VERSION__: JSON.stringify(version) },
  server: { host: '127.0.0.1', fs: { allow: ['..', '../..'] } },
  build: {
    outDir: '../dist',
    emptyOutDir: true,
  },
});
