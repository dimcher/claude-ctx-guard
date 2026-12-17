import { defineConfig } from 'vite-plus';

export default defineConfig({
  build: {
    outDir: 'dist',
    sourcemap: true,
    minify: false,
    lib: {
      entry: 'src/main.ts',
      formats: ['iife'],
      name: 'ctxGuardDashboard',
      fileName: () => 'main.js',
    },
    rolldownOptions: {
      output: { strict: true },
    },
  },
  test: {
    include: ['test/**/*.test.ts'],
    environment: 'node',
  },
  fmt: {
    printWidth: 120,
    singleQuote: true,
    tabWidth: 2,
    useTabs: false,
    semi: true,
    trailingComma: 'all',
    arrowParens: 'always',
    ignorePatterns: ['dist/**', 'index.html', 'package-lock.json'],
  },
  lint: {
    ignorePatterns: ['dist/**', 'test/**', 'vite.config.ts'],
    options: {
      typeAware: true,
      typeCheck: true,
    },
    plugins: ['typescript', 'unicorn', 'oxc'],
    categories: {
      correctness: 'error',
    },
    rules: {
      'no-console': 'off',
      'typescript/no-unused-vars': ['error', { argsIgnorePattern: '^_' }],
      'typescript/no-explicit-any': 'warn',
      'typescript/consistent-type-imports': 'error',
      'typescript/no-non-null-assertion': 'warn',
      'typescript/no-unsafe-assignment': 'warn',
      'typescript/no-unsafe-argument': 'warn',
      'typescript/no-unnecessary-condition': 'warn',
      'typescript/restrict-template-expressions': 'warn',
      'typescript/restrict-plus-operands': 'warn',
      'typescript/no-floating-promises': 'warn',
      'typescript/no-confusing-void-expression': 'warn',
      'typescript/no-unsafe-member-access': 'warn',
      'typescript/no-unsafe-call': 'warn',
      'typescript/no-unsafe-return': 'warn',
      'typescript/no-misused-promises': 'warn',
      'typescript/await-thenable': 'warn',
      'typescript/no-unnecessary-type-assertion': 'warn',
    },
  },
});
