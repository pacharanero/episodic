import { defineConfig } from 'vite';

export default defineConfig({
  build: {
    // The bundle drops the dependencies' licence comments, and eps ships it
    // inside the binary, so their notices ship alongside it.
    license: { fileName: 'licences.md' },
    rolldownOptions: {
      onwarn(warning, warn) {
        // Client-only SPA: React Server Component directives in dependencies
        // have no effect. Keep all other bundler warnings visible.
        if (warning.code === 'MODULE_LEVEL_DIRECTIVE' && warning.message.includes('use client')) return;
        warn(warning);
      },
    },
  },
});
