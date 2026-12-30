import { defineConfig } from 'astro/config';
import starlight from '@astrojs/starlight';

const GITHUB = 'https://github.com/priva-sync/priva-sync';

// Published to GitHub Pages as a project site (ADR-0092).
export default defineConfig({
  site: 'https://priva-sync.github.io',
  base: '/priva-sync',
  trailingSlash: 'always',
  integrations: [
    starlight({
      title: 'PrivaSync',
      description:
        'Self-hosted file sync with a Go server, a web UI and desktop clients. Files stay plain files on your disk.',
      logo: { src: './src/assets/logo.png', alt: 'PrivaSync' },
      favicon: '/favicon.png',
      defaultLocale: 'root',
      locales: {
        root: { label: 'English', lang: 'en' },
        de: { label: 'Deutsch', lang: 'de' },
      },
      social: [{ icon: 'github', label: 'GitHub', href: GITHUB }],
      editLink: { baseUrl: `${GITHUB}/edit/main/website/` },
      lastUpdated: false,
      customCss: ['./src/styles/custom.css'],
      components: {
        Hero: './src/components/Hero.astro',
        ThemeSelect: './src/components/ThemeSelect.astro',
        LanguageSelect: './src/components/LanguageSelect.astro',
        SiteTitle: './src/components/SiteTitle.astro',
        PageTitle: './src/components/PageTitle.astro',
      },
      expressiveCode: {
        themes: ['github-dark-dimmed', 'github-light'],
        styleOverrides: {
          borderRadius: '0.7rem',
          borderColor: 'var(--ps-code-border)',
          codeFontSize: '0.84rem',
          codePaddingInline: '1.1rem',
          codeBackground: ({ theme }) => (theme.type === 'dark' ? '#0b1220' : '#f8fafc'),
          frames: {
            frameBoxShadowCssValue: 'none',
            editorTabBarBackground: ({ theme }) => (theme.type === 'dark' ? '#111a2e' : '#f1f5f9'),
            editorActiveTabBackground: ({ theme }) => (theme.type === 'dark' ? '#0b1220' : '#f8fafc'),
            terminalTitlebarBackground: ({ theme }) => (theme.type === 'dark' ? '#111a2e' : '#f1f5f9'),
            terminalBackground: ({ theme }) => (theme.type === 'dark' ? '#0b1220' : '#f8fafc'),
          },
        },
      },
      sidebar: [
        {
          label: 'Getting started',
          translations: { de: 'Erste Schritte' },
          items: [
            { slug: 'getting-started/introduction' },
            { slug: 'getting-started/how-it-works' },
            { slug: 'getting-started/quick-start' },
          ],
        },
        {
          label: 'Administration',
          translations: { de: 'Administration' },
          items: [{ autogenerate: { directory: 'admin' } }],
        },
        {
          label: 'User guide',
          translations: { de: 'Benutzerhandbuch' },
          items: [{ autogenerate: { directory: 'guide' } }],
        },
        {
          label: 'Reference',
          translations: { de: 'Referenz' },
          items: [
            { slug: 'reference/architecture' },
            { slug: 'reference/decisions' },
            { slug: 'reference/glossary' },
            {
              label: 'Releases',
              translations: { de: 'Releases' },
              link: `${GITHUB}/releases`,
              attrs: { target: '_blank' },
            },
          ],
        },
      ],
    }),
  ],
});
