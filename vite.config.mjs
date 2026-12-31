import { defineConfig } from 'vite';
import { readFileSync } from 'node:fs';
import { dirname } from 'node:path';
import { fileURLToPath } from 'node:url';
import { loadDesktopPresetWebNodes } from './android/node-presets.mjs';

const rootDir = dirname(fileURLToPath(import.meta.url));
const { version } = JSON.parse(readFileSync(new URL('./package.json', import.meta.url), 'utf8'));
const presetWebNodes = loadDesktopPresetWebNodes(rootDir);

export default defineConfig({
  root: 'ui',
  base: './',
  define: {
    __APP_VERSION__: JSON.stringify(version),
    __PRESET_WEB_NODES__: JSON.stringify(presetWebNodes),
  },
  server: { host: '127.0.0.1', fs: { allow: ['..', '../..'] } },
  build: {
    outDir: '../dist',
    emptyOutDir: true,
  },
});
