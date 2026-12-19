import React, { memo } from 'react';
import { Highlight, themes } from 'prism-react-renderer';
import { Check, Copy } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import { cn } from '@/lib/utils';
import { useClipboard } from '@/hooks/useClipboard';
import { MermaidBlock } from './MermaidBlock';

// Extract CodeBlock component to allow injecting isDark prop
// Memoized to prevent expensive syntax highlighting re-runs during text streaming
export const CodeBlock = memo(
  ({
    children,
    className,
    isDark,
    inline: _inline, // Exclude custom markdown prop from DOM props
    node: _node, // Exclude custom markdown prop from DOM props
    ...props
  }: React.ComponentPropsWithoutRef<'code'> & {
    inline?: boolean;
    node?: unknown;
    isDark?: boolean;
  }) => {
    void _inline;
    void _node;

    // #3567: copying code is the core post-answer action, so every fenced
    // block gets a hover/focus-visible copy button (same pattern as
    // MessageActionBar) with success feedback.
    const { t } = useTranslation();
    const { copied, copyToClipboard } = useClipboard();

    // Distinguish inline code vs block code
    // ReactMarkdown passes className="language-xxx" for code blocks
    const match = /language-(\w+)/.exec(className || '');
    const language = match ? match[1] : '';

    if (!language) {
      // Inline code
      return (
        <code
          className={cn(
            'markdown-inline-code px-1.5 py-0.5 mx-0.5 rounded-md font-mono text-[0.875em] font-medium bg-muted/80 dark:bg-muted/50 text-foreground dark:text-foreground/90 border border-border/80 dark:border-border/60 break-all transition-colors',
            className,
          )}
          {...props}
        >
          {children}
        </code>
      );
    }

    // Block code with syntax highlighting
    const code = String(children).replace(/\n$/, '');

    // Mermaid diagrams: route away from prism (component-level; no remark plugin)
    if (language === 'mermaid') {
      return <MermaidBlock code={code} isDark={Boolean(isDark)} />;
    }

    return (
      <div className="group/code relative">
        <button
          type="button"
          onClick={() => {
            void copyToClipboard(code);
          }}
          aria-label={
            copied
              ? t('agent.codeBlock.copied', 'Copied')
              : t('agent.codeBlock.copy', 'Copy code')
          }
          className={cn(
            'absolute right-2 top-2 z-10 rounded-md border border-border bg-muted/90 p-1.5 text-muted-foreground opacity-0 transition-opacity hover:text-foreground',
            'group-hover/code:opacity-100 focus-visible:opacity-100',
            copied && 'opacity-100',
          )}
        >
          {copied ? (
            <Check className="h-3.5 w-3.5" />
          ) : (
            <Copy className="h-3.5 w-3.5" />
          )}
        </button>
        <Highlight
          theme={isDark ? themes.oneDark : themes.oneLight}
          code={code}
          language={language}
        >
          {({
            className: highlightClassName,
            style,
            tokens,
            getLineProps,
            getTokenProps,
          }) => (
            <code
              className={cn(
                highlightClassName,
                'block font-mono text-sm whitespace-pre [tab-size:2]',
                className,
              )}
              style={style}
            >
              {tokens.map((line, i) => (
                <div key={i} {...getLineProps({ line })}>
                  {line.length === 1 && line[0].content === '' ? (
                    <span>&#8203;</span>
                  ) : (
                    line.map((token, key) => (
                      <span key={key} {...getTokenProps({ token })} />
                    ))
                  )}
                </div>
              ))}
            </code>
          )}
        </Highlight>
      </div>
    );
  },
  (prevProps, nextProps) => {
    // Custom comparison function for React.memo
    // ReactMarkdown passes a new array for `children` on every render, which breaks
    // standard shallow comparison. We manually compare the stringified content.

    // 1. Compare isDark (theme change)
    if (prevProps.isDark !== nextProps.isDark) return false;

    // 2. Compare className (language change)
    if (prevProps.className !== nextProps.className) return false;

    // 3. Compare inline prop
    if (prevProps.inline !== nextProps.inline) return false;

    // 4. Compare content (children)
    // Code content is usually a string or array of strings.
    // String() handles both cases appropriately for equality check.
    if (prevProps.children === nextProps.children) return true;

    // Normalize in the same way as the rendered `code` value used by Highlight
    // to prevent re-renders when only trailing whitespace/newlines differ.
    const prevCode = String(prevProps.children).replace(/\n$/, '');
    const nextCode = String(nextProps.children).replace(/\n$/, '');
    return prevCode === nextCode;
  },
);

CodeBlock.displayName = 'CodeBlock';
