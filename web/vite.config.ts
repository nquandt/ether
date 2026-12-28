import { createHash } from 'node:crypto';
import { readFileSync, readdirSync } from 'node:fs';
import { defineConfig, type Plugin } from 'vite';
import react from '@vitejs/plugin-react';

const node = 'http://127.0.0.1:4790';

/**
 * One id per build: baked into the bundle (`__ETHER_BUILD__`) and written to
 * `/version.json`, which the running app reads to see that a new build is on
 * the node (src/pwa/updater.ts). `ETHER_BUILD_ID` sets it (a release can use
 * its version); otherwise a time and a random part.
 */
const buildId =
  process.env.ETHER_BUILD_ID ||
  `${new Date().toISOString().replace(/[-:]/g, '').slice(0, 15)}-${Math.random().toString(36).slice(2, 8)}`;

/** Files the service worker never keeps: the build id must come from the node. */
const notShell = new Set(['index.html', 'version.json']);

/**
 * Writes sw.js from the template in this folder, with the list of shell files
 * of this build and a version made from their contents, so a new build
 * replaces the kept shell and the same build keeps it.
 */
function serviceWorker(): Plugin {
  return {
    name: 'ether-sw',
    apply: 'build',
    // After the HTML plugin, so index.html is in the bundle and in the version.
    enforce: 'post',
    generateBundle(_, bundle) {
      // Not the icons and the manifest: the node can draw them in other colors.
      const pub = readdirSync(new URL('./public/', import.meta.url)).filter((f) => !/^(icon|favicon|apple-touch-icon|manifest)/.test(f));
      const files = Object.keys(bundle).filter((f) => !notShell.has(f) && !f.endsWith('.map'));
      const shell = ['/', ...[...files, ...pub].sort().map((f) => `/${f}`)];
      const hash = createHash('sha256');
      for (const [name, f] of Object.entries(bundle).sort(([a], [b]) => a.localeCompare(b))) {
        if (name === 'version.json') continue;
        hash.update(name).update(f.type === 'chunk' ? f.code : f.source);
      }
      for (const f of [...pub].sort()) hash.update(f).update(readFileSync(new URL(`./public/${f}`, import.meta.url)));
      const version = hash.digest('hex').slice(0, 16);
      const source = readFileSync(new URL('./sw.js', import.meta.url), 'utf8')
        .replace("'__VERSION__'", JSON.stringify(version))
        .replace('__SHELL__', JSON.stringify(shell));
      this.emitFile({ type: 'asset', fileName: 'sw.js', source });
    },
  };
}

/** Writes /version.json with the build id. */
function versionFile(): Plugin {
  return {
    name: 'ether-version',
    apply: 'build',
    generateBundle() {
      this.emitFile({ type: 'asset', fileName: 'version.json', source: JSON.stringify({ build: buildId }) + '\n' });
    },
  };
}

export default defineConfig({
  plugins: [react(), versionFile(), serviceWorker()],
  define: { __ETHER_BUILD__: JSON.stringify(buildId) },
  server: {
    proxy: {
      '/api': { target: node, changeOrigin: false },
      '/gw': { target: node, changeOrigin: false },
      '/get': { target: node, changeOrigin: false },
    },
  },
  build: { outDir: 'dist', emptyOutDir: true },
});
