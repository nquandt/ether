import { createHash } from 'node:crypto';
import { readFileSync, readdirSync } from 'node:fs';
import { defineConfig, type Plugin } from 'vite';
import react from '@vitejs/plugin-react';

const node = 'http://127.0.0.1:4790';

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
      const pub = readdirSync(new URL('./public/', import.meta.url));
      const files = Object.keys(bundle).filter((f) => f !== 'index.html' && !f.endsWith('.map'));
      const shell = ['/', ...[...files, ...pub].sort().map((f) => `/${f}`)];
      const hash = createHash('sha256');
      for (const [name, f] of Object.entries(bundle).sort(([a], [b]) => a.localeCompare(b))) {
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

export default defineConfig({
  plugins: [react(), serviceWorker()],
  server: {
    proxy: {
      '/api': { target: node, changeOrigin: false },
      '/gw': { target: node, changeOrigin: false },
    },
  },
  build: { outDir: 'dist', emptyOutDir: true },
});
