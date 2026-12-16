import { defineConfig } from 'vite';
import react from '@vitejs/plugin-react';

export default defineConfig({
  plugins: [react()],
  clearScreen: false,
  build: { target: ['chrome107', 'edge107', 'safari15.4'] },
  server: { host: '127.0.0.1', port: 1420, strictPort: true },
});
