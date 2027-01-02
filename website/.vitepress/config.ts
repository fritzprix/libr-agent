import { createRequire } from 'node:module';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { defineConfig, type HeadConfig } from 'vitepress';
import { withMermaid } from 'vitepress-plugin-mermaid';

const require = createRequire(import.meta.url);
const vueRoot = dirname(require.resolve('vue/package.json'));
const websiteRoot = dirname(dirname(fileURLToPath(import.meta.url)));
const repo = 'https://github.com/fritzprix/libr-agent';
/** GitHub Pages site origin including VitePress `base`. */
const siteHostname = 'https://fritzprix.github.io/libr-agent/';
const ogImage = `${siteHostname}og-image.png`;

const koNav = [
  { text: '시작하기', link: '/getting-started/5-minute-tutorial' },
  { text: '모델 연결', link: '/getting-started/connecting-models' },
  { text: '문제 해결', link: '/guides/troubleshooting' },
  { text: 'GitHub', link: repo },
  { text: 'Releases', link: `${repo}/releases/latest` },
];

const enNav = [
  { text: 'Get started', link: '/en/getting-started/5-minute-tutorial' },
  { text: 'Connect models', link: '/en/getting-started/connecting-models' },
  { text: 'Troubleshooting', link: '/en/guides/troubleshooting' },
  { text: 'GitHub', link: repo },
  { text: 'Releases', link: `${repo}/releases/latest` },
];

const koSidebar = [
  {
    text: '시작하기',
    items: [
      { text: '소개', link: '/' },
      { text: '5분 시작 가이드', link: '/getting-started/5-minute-tutorial' },
      { text: '에이전트 첫 대화', link: '/getting-started/first-agent' },
      { text: '모델 연결하기', link: '/getting-started/connecting-models' },
    ],
  },
  {
    text: '가이드',
    items: [
      { text: '스킬 (scope·배포)', link: '/guides/skills' },
      { text: '서브 에이전트 · 오케스트레이션', link: '/guides/sub-agents' },
      {
        text: '오케스트레이션 실전 예시',
        link: '/guides/orchestration-examples',
      },
      { text: 'Assistants', link: '/guides/assistants' },
      { text: 'Playbooks', link: '/guides/playbooks' },
      { text: 'Solution Recipes (레시피)', link: '/guides/recipes' },
      { text: '예약 작업 (Scheduled Tasks)', link: '/guides/scheduled-tasks' },
      { text: '자동화 개요', link: '/guides/automation' },
      { text: '세션 루프 (loop)', link: '/guides/loop' },
      {
        text: '끝나면 이어서 진행 (call-me-back)',
        link: '/guides/call-me-back',
      },
      {
        text: '브라우저 자동화 (일상 Chrome)',
        link: '/guides/browser-sidecar',
      },
      { text: 'Extensions (MCP 도구 설치)', link: '/guides/extensions' },
      { text: '내장 도구 레퍼런스', link: '/guides/builtin-tools' },
      { text: '커스텀 MCP', link: '/guides/custom-mcp' },
      { text: '세션 관리', link: '/guides/sessions' },
      { text: '세션 내보내기 (Export)', link: '/guides/session-export' },
      { text: '공유 PC 보안', link: '/guides/shared-pc-security' },
      { text: '기기 (Devices)', link: '/guides/devices' },
      { text: '네비게이션 가이드', link: '/guides/navigation-guide' },
      { text: '문제 해결', link: '/guides/troubleshooting' },
    ],
  },
  {
    text: 'FAQ',
    items: [
      { text: '자주 묻는 질문', link: '/faq/common-questions' },
      { text: '에러 코드', link: '/faq/error-codes' },
    ],
  },
  {
    text: '시나리오',
    items: [
      { text: '코드 리뷰', link: '/scenarios/code-review' },
      { text: '조사·리포트', link: '/scenarios/research' },
      { text: '파일 처리', link: '/scenarios/file-management' },
      { text: '웹 브라우징', link: '/scenarios/web-browsing' },
      { text: '자동화 워크플로우', link: '/scenarios/automation' },
    ],
  },
];

const enSidebar = [
  {
    text: 'Get started',
    items: [
      { text: 'Overview', link: '/en/' },
      {
        text: '5-minute tutorial',
        link: '/en/getting-started/5-minute-tutorial',
      },
      { text: 'First agent chat', link: '/en/getting-started/first-agent' },
      {
        text: 'Connecting models',
        link: '/en/getting-started/connecting-models',
      },
    ],
  },
  {
    text: 'Guides',
    items: [
      { text: 'Skills', link: '/en/guides/skills' },
      { text: 'Sub-agents & orchestration', link: '/en/guides/sub-agents' },
      {
        text: 'Orchestration examples',
        link: '/en/guides/orchestration-examples',
      },
      { text: 'Assistants', link: '/en/guides/assistants' },
      { text: 'Playbooks', link: '/en/guides/playbooks' },
      { text: 'Solution Recipes', link: '/en/guides/recipes' },
      { text: 'Scheduled Tasks', link: '/en/guides/scheduled-tasks' },
      { text: 'Automation Overview', link: '/en/guides/automation' },
      { text: 'Session loops (loop)', link: '/en/guides/loop' },
      {
        text: 'Continue when done (call-me-back)',
        link: '/en/guides/call-me-back',
      },
      {
        text: 'Browser automation (your Chrome)',
        link: '/en/guides/browser-sidecar',
      },
      { text: 'Extensions (MCP Tools)', link: '/en/guides/extensions' },
      { text: 'Built-in Tools', link: '/en/guides/builtin-tools' },
      { text: 'Custom MCP', link: '/en/guides/custom-mcp' },
      { text: 'Sessions', link: '/en/guides/sessions' },
      { text: 'Session Export', link: '/en/guides/session-export' },
      { text: 'Shared-PC security', link: '/en/guides/shared-pc-security' },
      { text: 'Devices', link: '/en/guides/devices' },
      { text: 'Navigation Guide', link: '/en/guides/navigation-guide' },
      { text: 'Troubleshooting', link: '/en/guides/troubleshooting' },
    ],
  },
  {
    text: 'FAQ',
    items: [
      { text: 'Common questions', link: '/en/faq/common-questions' },
      { text: 'Error codes', link: '/en/faq/error-codes' },
    ],
  },
  {
    text: 'Scenarios',
    items: [
      { text: 'Code Review', link: '/en/scenarios/code-review' },
      { text: 'Research & Report', link: '/en/scenarios/research' },
      { text: 'File Management', link: '/en/scenarios/file-management' },
      { text: 'Web Browsing', link: '/en/scenarios/web-browsing' },
      { text: 'Automation Workflow', link: '/en/scenarios/automation' },
    ],
  },
];

/** Absolute page URL with cleanUrls (no `.html`). */
function absolutePageUrl(relativePath: string): string {
  const clean = relativePath
    .replace(/(?:(^|\/)index)?\.md$/u, '$1')
    .replace(/\.md$/u, '');
  if (!clean) {
    return siteHostname;
  }
  return new URL(clean, siteHostname).href;
}

/** Map KO ↔ EN content paths for hreflang when a peer page exists. */
function alternateLocalePath(relativePath: string): string | null {
  const normalized = relativePath.replace(/\\/gu, '/');
  if (normalized.startsWith('en/')) {
    return normalized.slice(3) || 'index.md';
  }
  if (normalized === '404.md') {
    return null;
  }
  return `en/${normalized}`;
}

// withMermaid takes a single config object: it registers the mermaid fence
// renderer, merges its own vite plugins/aliases (the `vue` alias and `dedupe`
// below survive the merge), and forces a dark mermaid theme in dark mode.
export default withMermaid(
  defineConfig({
    title: 'LibrAgent',
    description:
      'A local agent operating environment — pick your model, install tools like apps, run coordination patterns; work stays on your machine.',
    // Project Pages: https://fritzprix.github.io/libr-agent/
    base: '/libr-agent/',
    srcDir: '../docs/user',
    srcExclude: ['**/README.md'],
    cleanUrls: true,
    lastUpdated: true,
    ignoreDeadLinks: false,
    sitemap: {
      hostname: siteHostname,
    },
    head: [
      ['link', { rel: 'icon', href: '/libr-agent/favicon.ico', sizes: 'any' }],
      [
        'link',
        {
          rel: 'icon',
          type: 'image/png',
          href: '/libr-agent/favicon.png',
        },
      ],
      ['link', { rel: 'apple-touch-icon', href: '/libr-agent/app-icon.png' }],
      ['meta', { name: 'theme-color', content: '#0f766e' }],
      ['meta', { property: 'og:type', content: 'website' }],
      ['meta', { property: 'og:site_name', content: 'LibrAgent Docs' }],
      ['meta', { property: 'og:image', content: ogImage }],
      ['meta', { property: 'og:image:width', content: '1200' }],
      ['meta', { property: 'og:image:height', content: '630' }],
      ['meta', { name: 'twitter:card', content: 'summary_large_image' }],
      ['meta', { name: 'twitter:image', content: ogImage }],
      [
        'script',
        { type: 'application/ld+json' },
        JSON.stringify({
          '@context': 'https://schema.org',
          '@type': 'SoftwareApplication',
          name: 'LibrAgent',
          alternateName: 'libr-agent',
          applicationCategory: 'DeveloperApplication',
          operatingSystem: 'Windows, macOS, Linux',
          license: 'https://opensource.org/licenses/MIT',
          url: siteHostname,
          downloadUrl: `${repo}/releases/latest`,
          codeRepository: repo,
          description:
            'A local agent operating environment — pick your model, install tools like apps, run coordination patterns; work stays on your machine.',
          offers: {
            '@type': 'Offer',
            price: '0',
            priceCurrency: 'USD',
          },
        }),
      ],
    ],
    transformPageData(pageData) {
      if (pageData.relativePath === '404.md') {
        return;
      }

      const url = absolutePageUrl(pageData.relativePath);
      const isEn = pageData.relativePath.replace(/\\/gu, '/').startsWith('en/');
      const title = pageData.title
        ? `${pageData.title} | LibrAgent`
        : 'LibrAgent';
      const description =
        pageData.description ||
        (isEn
          ? 'A local agent operating environment — pick your model, install tools like apps, run coordination patterns; work stays on your machine.'
          : '로컬 에이전트 운영 환경 — 모델 선택, 앱처럼 도구 설치, 협업 패턴 실행. 결과물은 내 머신에 파일로 남습니다.');
      const ogLocale = isEn ? 'en_US' : 'ko_KR';

      const head: HeadConfig[] = [
        ['link', { rel: 'canonical', href: url }],
        ['meta', { property: 'og:url', content: url }],
        ['meta', { property: 'og:title', content: title }],
        ['meta', { property: 'og:description', content: description }],
        ['meta', { property: 'og:locale', content: ogLocale }],
        ['meta', { name: 'twitter:title', content: title }],
        ['meta', { name: 'twitter:description', content: description }],
      ];

      const altRel = alternateLocalePath(pageData.relativePath);
      if (altRel) {
        const altUrl = absolutePageUrl(altRel);
        const selfHreflang = isEn ? 'en' : 'ko';
        const altHreflang = isEn ? 'ko' : 'en';
        head.push(
          ['link', { rel: 'alternate', hreflang: selfHreflang, href: url }],
          ['link', { rel: 'alternate', hreflang: altHreflang, href: altUrl }],
          [
            'link',
            {
              rel: 'alternate',
              hreflang: 'x-default',
              href: isEn ? url : altUrl,
            },
          ],
        );
        head.push([
          'meta',
          {
            property: 'og:locale:alternate',
            content: isEn ? 'ko_KR' : 'en_US',
          },
        ]);
      }

      pageData.frontmatter.head ??= [];
      pageData.frontmatter.head.push(...head);
    },
    vite: {
      // srcDir is ../docs/user; keep static SEO assets under website/public.
      publicDir: join(websiteRoot, 'public'),
      resolve: {
        alias: {
          vue: vueRoot,
          'vue/server-renderer': join(vueRoot, 'server-renderer'),
        },
        dedupe: ['vue'],
      },
      server: {
        fs: {
          allow: ['..'],
        },
      },
    },
    locales: {
      root: {
        label: '한국어',
        lang: 'ko-KR',
        title: 'LibrAgent',
        description:
          '로컬 에이전트 운영 환경 — 모델 선택, 앱처럼 도구 설치, 협업 패턴 실행. 결과물은 내 머신에 파일로 남습니다.',
        themeConfig: {
          nav: koNav,
          sidebar: koSidebar,
          editLink: {
            pattern: `${repo}/edit/main/docs/user/:path`,
            text: 'GitHub에서 이 페이지 수정',
          },
          footer: {
            message: 'Released under the MIT License.',
            copyright: 'Copyright © LibrAgent contributors',
          },
          outline: { label: '이 페이지' },
          docFooter: { prev: '이전', next: '다음' },
          lastUpdated: { text: '마지막 업데이트' },
          returnToTopLabel: '맨 위로',
          sidebarMenuLabel: '메뉴',
          darkModeSwitchLabel: '테마',
          lightModeSwitchTitle: '라이트 모드',
          darkModeSwitchTitle: '다크 모드',
        },
      },
      en: {
        label: 'English',
        lang: 'en-US',
        link: '/en/',
        title: 'LibrAgent',
        description:
          'A local agent operating environment — pick your model, install tools like apps, run coordination patterns; work stays on your machine.',
        themeConfig: {
          nav: enNav,
          sidebar: enSidebar,
          editLink: {
            pattern: `${repo}/edit/main/docs/user/:path`,
            text: 'Edit this page on GitHub',
          },
          footer: {
            message: 'Released under the MIT License.',
            copyright: 'Copyright © LibrAgent contributors',
          },
        },
      },
    },
    themeConfig: {
      logo: '/app-icon.png',
      socialLinks: [{ icon: 'github', link: repo }],
      search: {
        provider: 'local',
      },
    },
  }),
);
