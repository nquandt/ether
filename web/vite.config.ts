import { defineConfig } from 'vite';
import react from '@vitejs/plugin-react';

const node = 'http://127.0.0.1:4790';

export default defineConfig({
  plugins: [react()],
  server: {
    proxy: {
      '/api': { target: node, changeOrigin: false },
      '/gw': { target: node, changeOrigin: false },
    },
  },
  build: { outDir: 'dist', emptyOutDir: true },
});
