#!/usr/bin/env node
// Guard against CommonMark bold flanking leaks in docs/user (issue #3893).
//
// A closing `**` that is preceded by punctuation (`)`, `」`, `` ` `` …) and
// immediately followed by a non-whitespace, non-punctuation character (e.g. a
// Korean particle) is not "right-flanking" in CommonMark, so the emphasis does
// not close and the literal `**` leaks into the rendered HTML (#3892 fixed 7
// such occurrences). The mirror rule applies to opening runs: `**` followed by
// punctuation but preceded by a letter/number cannot open emphasis.
//
// This scanner is source-level (no docs build needed) and deliberately
// conservative: it only flags the two punctuation-flanking failure modes and
// never flags runs adjacent to whitespace, inline code content, or fenced
// code blocks. Known limitation: `**` runs are paired per line (even index =
// opener, odd = closer); pathological cross-line delimiter re-pairing in
// cmark is out of scope.
//
// Usage:
//   node scripts/check-docs-flanking.mjs                 # all docs/user/**/*.md
//   node scripts/check-docs-flanking.mjs a.md b.md       # explicit files
//   node scripts/check-docs-flanking.mjs --changed REF   # docs/user/*.md changed in REF...HEAD
//
// Exit codes: 0 = clean, 1 = leaks found, 2 = usage/IO error.

import fs from 'node:fs';
import path from 'node:path';
import { execFileSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const DOCS_USER_REL = 'docs/user';

// CommonMark "ASCII punctuation" (the characters outside \p{P} that still
// count as punctuation for flanking rules).
const ASCII_PUNCT = new Set([...'!"#$%&\'()*+,-./:;<=>?@[\\]^_`{|}~']);

/**
 * @param {string | null} ch
 * @returns {boolean}
 */
export function isPunctuation(ch) {
  if (ch == null) return false;
  return ASCII_PUNCT.has(ch) || /\p{P}/u.test(ch);
}

/**
 * Line start/end boundaries count as whitespace for flanking purposes.
 * @param {string | null} ch
 */
export function isWhitespaceOrBoundary(ch) {
  return ch == null || /\s/.test(ch);
}

/**
 * Mask inline code span contents (backticks themselves are kept, because the
 * character adjacent to a `**` run — e.g. the closing backtick in
 * ``**`code`**`` — matters for flanking). Unterminated backtick runs are left
 * as-is per CommonMark (they are literal text).
 * @param {string} line
 * @returns {string}
 */
export function maskInlineCode(line) {
  let out = '';
  let i = 0;
  while (i < line.length) {
    if (line[i] !== '`') {
      out += line[i];
      i += 1;
      continue;
    }
    let openEnd = i;
    while (line[openEnd] === '`') openEnd += 1;
    const openLen = openEnd - i;
    let j = openEnd;
    let closed = false;
    while (j < line.length) {
      if (line[j] !== '`') {
        j += 1;
        continue;
      }
      let closeEnd = j;
      while (line[closeEnd] === '`') closeEnd += 1;
      if (closeEnd - j === openLen) {
        out +=
          line.slice(i, openEnd) +
          'x'.repeat(j - openEnd) +
          line.slice(j, closeEnd);
        i = closeEnd;
        closed = true;
        break;
      }
      j = closeEnd;
    }
    if (!closed) {
      out += line.slice(i);
      break;
    }
  }
  return out;
}

/**
 * Find flanking leaks on one line of markdown (already code-masked, fence-free).
 * @param {string} line
 * @returns {{ col: number, kind: 'open' | 'close', pre: string | null, post: string | null }[]}
 */
export function findFlankingLeaks(line) {
  const runs = [];
  let i = 0;
  while (i < line.length) {
    if (line[i] === '*') {
      let end = i;
      while (line[end] === '*') end += 1;
      // Only exactly-2 asterisk runs are bold delimiters we guard; single,
      // triple, and longer runs are left alone (not a `**` leak pattern).
      if (end - i === 2) runs.push(i);
      i = end;
    } else {
      i += 1;
    }
  }

  const leaks = [];
  runs.forEach((col, k) => {
    const pre = col > 0 ? line[col - 1] : null;
    const post = col + 2 < line.length ? line[col + 2] : null;
    if (k % 2 === 1) {
      // Closing run: fails right-flanking when preceded by punctuation and
      // followed by something that is neither whitespace nor punctuation.
      if (
        isPunctuation(pre) &&
        !isWhitespaceOrBoundary(post) &&
        !isPunctuation(post)
      ) {
        leaks.push({ col, kind: 'close', pre, post });
      }
    } else if (
      // Opening run: fails left-flanking when followed by punctuation and
      // preceded by something that is neither whitespace nor punctuation.
      isPunctuation(post) &&
      !isWhitespaceOrBoundary(pre) &&
      !isPunctuation(pre)
    ) {
      leaks.push({ col, kind: 'open', pre, post });
    }
  });
  return leaks;
}

/**
 * Scan markdown source text. Fenced code blocks are skipped.
 * @param {string} text
 * @returns {{ line: number, col: number, kind: 'open' | 'close', text: string }[]}
 */
export function scanMarkdown(text) {
  const leaks = [];
  let inFence = false;
  let fenceChar = '';
  const lines = text.split('\n');
  lines.forEach((raw, idx) => {
    const fenceMatch = raw.match(/^ {0,3}(`{3,}|~{3,})/);
    if (fenceMatch) {
      const char = fenceMatch[1][0];
      if (!inFence) {
        inFence = true;
        fenceChar = char;
      } else if (char === fenceChar) {
        inFence = false;
        fenceChar = '';
      }
      return;
    }
    if (inFence) return;
    const masked = maskInlineCode(raw);
    for (const leak of findFlankingLeaks(masked)) {
      const from = Math.max(0, leak.col - 30);
      const to = Math.min(masked.length, leak.col + 32);
      leaks.push({
        line: idx + 1,
        col: leak.col,
        kind: leak.kind,
        text: masked.slice(from, to),
      });
    }
  });
  return leaks;
}

/**
 * Recursively list markdown files under a directory (repo-relative).
 * @param {string} relDir
 * @returns {string[]}
 */
export function listMarkdownFiles(relDir) {
  const absDir = path.join(ROOT, relDir);
  if (!fs.existsSync(absDir)) {
    throw new Error(`directory not found: ${relDir}`);
  }
  /** @type {string[]} */
  const out = [];
  const walk = (abs, rel) => {
    for (const entry of fs.readdirSync(abs, { withFileTypes: true })) {
      const absChild = path.join(abs, entry.name);
      const relChild = rel ? `${rel}/${entry.name}` : entry.name;
      if (entry.isDirectory()) {
        walk(absChild, relChild);
      } else if (entry.isFile() && entry.name.toLowerCase().endsWith('.md')) {
        out.push(relChild);
      }
    }
  };
  walk(absDir, relDir);
  return out.sort();
}

/**
 * docs/user markdown files changed between <ref>...HEAD (deletions excluded).
 * @param {string} ref
 * @returns {string[]}
 */
export function listChangedMarkdown(ref) {
  const stdout = execFileSync(
    'git',
    [
      'diff',
      '--name-only',
      '--diff-filter=ACMR',
      `${ref}...HEAD`,
      '--',
      `${DOCS_USER_REL}/`,
    ],
    { cwd: ROOT, encoding: 'utf8' },
  );
  return stdout
    .split('\n')
    .map((s) => s.trim())
    .filter((s) => s.toLowerCase().endsWith('.md'));
}

function formatLeak(relPath, leak) {
  const rule =
    leak.kind === 'close'
      ? 'closing ** preceded by punctuation and followed by a non-punctuation char (CommonMark right-flanking failure)'
      : 'opening ** followed by punctuation and preceded by a non-punctuation char (CommonMark left-flanking failure)';
  return `${relPath}:${leak.line}: literal ** leaks (${rule})\n  near: …${leak.text}…`;
}

function main(argv) {
  let changedRef = null;
  /** @type {string[]} */
  const files = [];
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === '--changed') {
      changedRef = argv[i + 1];
      if (!changedRef) {
        console.error('--changed requires a git ref');
        return 2;
      }
      i += 1;
    } else if (arg === '--help' || arg === '-h') {
      console.log(
        'usage: node scripts/check-docs-flanking.mjs [--changed REF] [files...]',
      );
      return 0;
    } else {
      files.push(arg);
    }
  }

  /** @type {string[]} */
  let targets;
  try {
    if (changedRef) {
      targets = listChangedMarkdown(changedRef);
    } else if (files.length) {
      targets = files;
      for (const f of files) {
        if (!fs.existsSync(path.join(ROOT, f))) {
          console.error(`file not found: ${f}`);
          return 2;
        }
      }
    } else {
      targets = listMarkdownFiles(DOCS_USER_REL);
    }
  } catch (err) {
    console.error(`error: ${err.message}`);
    return 2;
  }

  let total = 0;
  for (const rel of targets) {
    let text;
    try {
      text = fs.readFileSync(path.join(ROOT, rel), 'utf8');
    } catch (err) {
      console.error(`error: cannot read ${rel}: ${err.message}`);
      return 2;
    }
    for (const leak of scanMarkdown(text)) {
      total += 1;
      console.log(formatLeak(rel, leak));
    }
  }

  if (total > 0) {
    console.error(
      `\n${total} bold flanking leak(s) in ${targets.length} scanned file(s). ` +
        'Fix by moving punctuation outside the bold, using <strong>…</strong>, ' +
        'or dropping the bold (see #3892 for the fix rules).',
    );
    return 1;
  }
  console.log(
    `docs flanking guard: OK (${targets.length} file(s) scanned, 0 leaks)`,
  );
  return 0;
}

const isDirectRun =
  process.argv[1] &&
  path.resolve(process.argv[1]) ===
    path.join(ROOT, 'scripts', 'check-docs-flanking.mjs');
if (isDirectRun) {
  process.exitCode = main(process.argv.slice(2));
}
