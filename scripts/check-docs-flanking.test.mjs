import { describe, expect, it } from 'vitest';
import {
  findFlankingLeaks,
  isPunctuation,
  isWhitespaceOrBoundary,
  maskInlineCode,
  scanMarkdown,
} from './check-docs-flanking.mjs';

// The 7 lines that leaked literal `**` before #3892 (exact pre-fix source text,
// verified against the built HTML of all 63 dist pages).
const LEAK_LINES = [
  '솔루션 레시피는 특정 사용 시나리오에 필요한 **MCP 서버 프리셋, 맞춤 어시스턴트, 예약 작업(Scheduled Task)**을 클릭 한 번으로 일괄 설치·설정해 주는 원클릭 워크플로우 템플릿입니다.',
  '3. **설치(Install)**를 진행하면 전용 어시스턴트와 예약 작업이 한 번에 자동 생성됩니다.',
  '대화 데이터는 PC 안의 파일로 남습니다. PC를 통째로 빼앗거나 분실했을 때 파일을 읽지 못하게 하는 것이 **디스크 전체 암호화(FDE)**입니다.',
  '> UI에 **「LLM Provider」**라는 메뉴/섹션 이름은 없습니다. 키는 **Provider API Keys**, 기본 모델은 **Default LLM**입니다.',
  'App Wizard가 쓰는 내장 서비스 **setup-wizard**(Setup Wizard Server)입니다. 문서/README의 **`bootstrap`**은 같은 기능의 별칭입니다.',
  '- 같은 폴더의 결과물을 함께 보고·고치려면, 위임할 때 **「지금 쓰는 작업 폴더를 그대로 쓰라」**고 말하세요.',
  '- 기본은 **별도 작업 폴더**입니다. 부모 폴더의 파일·로컬 스킬이 자동으로 따라가지 않습니다. 같은 결과물을 보려면 위임 때 **「지금 쓰는 작업 폴더를 그대로 쓰라」**고 하세요. [서브 에이전트 가이드](sub-agents.md)의 격리 규칙을 참고하고, `@skill:delegate`로 목표·경로를 다시 적으세요.',
];

// The 7 post-fix lines from #3892's fix PR (the forms that must pass).
const FIXED_LINES = [
  '솔루션 레시피는 특정 사용 시나리오에 필요한 <strong>MCP 서버 프리셋, 맞춤 어시스턴트, 예약 작업(Scheduled Task)</strong>을 클릭 한 번으로 일괄 설치·설정해 주는 원클릭 워크플로우 템플릿입니다.',
  '3. <strong>설치(Install)</strong>를 진행하면 전용 어시스턴트와 예약 작업이 한 번에 자동 생성됩니다.',
  '대화 데이터는 PC 안의 파일로 남습니다. PC를 통째로 빼앗거나 분실했을 때 파일을 읽지 못하게 하는 것이 <strong>디스크 전체 암호화(FDE)</strong>입니다.',
  '> UI에 「**LLM Provider**」라는 메뉴/섹션 이름은 없습니다. 키는 **Provider API Keys**, 기본 모델은 **Default LLM**입니다.',
  'App Wizard가 쓰는 내장 서비스 **setup-wizard**(Setup Wizard Server)입니다. 문서/README의 `bootstrap`은 같은 기능의 별칭입니다.',
  '- 같은 폴더의 결과물을 함께 보고·고치려면, 위임할 때 「**지금 쓰는 작업 폴더를 그대로 쓰라**」고 말하세요.',
  '- 기본은 **별도 작업 폴더**입니다. 부모 폴더의 파일·로컬 스킬이 자동으로 따라가지 않습니다. 같은 결과물을 보려면 위임 때 「**지금 쓰는 작업 폴더를 그대로 쓰라**」고 하세요. [서브 에이전트 가이드](sub-agents.md)의 격리 규칙을 참고하고, `@skill:delegate`로 목표·경로를 다시 적으세요.',
];

describe('#3892 leak patterns are detected', () => {
  it.each(LEAK_LINES)('flags exactly one leak: %s', (line) => {
    const leaks = scanMarkdown(line);
    expect(leaks).toHaveLength(1);
    expect(leaks[0].kind).toBe('close');
  });

  it('detects all 7 leaks across the pre-fix lines', () => {
    const total = LEAK_LINES.reduce(
      (sum, line) => sum + scanMarkdown(line).length,
      0,
    );
    expect(total).toBe(7);
  });

  it('flags the inline-code + particle case via the kept backtick', () => {
    // `**`bootstrap`**은` — the closing run is preceded by the code span's
    // backtick (punctuation), so masking the span content must not hide it.
    const leaks = scanMarkdown('문서/README의 **`bootstrap`**은 별칭입니다.');
    expect(leaks).toHaveLength(1);
    expect(leaks[0].kind).toBe('close');
  });

  it('flags an opening-run flanking failure', () => {
    // Opening `**` preceded by a letter and followed by punctuation cannot
    // open emphasis (left-flanking failure).
    const leaks = scanMarkdown('foo**(bar)** baz');
    expect(leaks).toHaveLength(1);
    expect(leaks[0].kind).toBe('open');
  });
});

describe('fixed forms pass', () => {
  it.each(FIXED_LINES)('flags nothing: %s', (line) => {
    expect(scanMarkdown(line)).toEqual([]);
  });
});

describe('code handling', () => {
  it('skips fenced code blocks', () => {
    const text = [
      '본문입니다.',
      '```md',
      '**설치(Install)**를',
      '「**지금**」고',
      '```',
      '계속 본문.',
    ].join('\n');
    expect(scanMarkdown(text)).toEqual([]);
  });

  it('skips tildle-fenced blocks too', () => {
    const text = ['~~~', '**설치(Install)**를', '~~~'].join('\n');
    expect(scanMarkdown(text)).toEqual([]);
  });

  it('ignores ** inside inline code', () => {
    expect(scanMarkdown('볼드 표기는 `**bold**`처럼 씁니다.')).toEqual([]);
  });

  it('masks code spans but keeps the backticks for flanking', () => {
    expect(maskInlineCode('`a**b`')).toBe('`xxxx`');
    expect(maskInlineCode('**`bootstrap`**은')).toBe('**`xxxxxxxxx`**은');
    // unterminated backtick run stays literal (CommonMark)
    expect(maskInlineCode('`a **b')).toBe('`a **b');
  });
});

describe('no false positives on clean forms', () => {
  const CLEAN = [
    '**(bar)** baz',
    '**text)**',
    '> **대상 독자:** 개발자(PR·Git 워크플로). 문서를 검토하세요.',
    '키는 **Provider API Keys**, 기본 모델은 **Default LLM**입니다.',
    '**a**, **b** 그리고 **c**',
    'a ** b ** c',
    '*single* 이탤릭과 **double** 볼드',
    '| **스킬** | 패턴 | 한 줄 |',
    '**a** b **c', // odd run count, no punct-flanking failure
    '설치는 **설치(Install', // unclosed bold is out of guard scope
    '- **모델 및 스택 자유도 (Local-First, MIT)**: OpenAI, Anthropic, Gemini, Groq API 키는 물론 로컬 **Ollama** 모델을 동일한 데스크톱 환경에서 연결합니다.',
    '**Provider API Keys**, **Default LLM**',
  ];
  it.each(CLEAN)('flags nothing: %s', (line) => {
    expect(findFlankingLeaks(line)).toEqual([]);
  });
});

describe('helpers', () => {
  it('classifies punctuation like CommonMark', () => {
    for (const ch of [')', '」', '`', '(', ':', '.', ',', '+', '<', '=']) {
      expect(isPunctuation(ch)).toBe(true);
    }
    for (const ch of ['을', '라', 'a', '1', ' ', null]) {
      expect(isPunctuation(ch)).toBe(false);
    }
  });

  it('treats line boundaries as whitespace', () => {
    expect(isWhitespaceOrBoundary(null)).toBe(true);
    expect(isWhitespaceOrBoundary(' ')).toBe(true);
    expect(isWhitespaceOrBoundary('을')).toBe(false);
  });
});
