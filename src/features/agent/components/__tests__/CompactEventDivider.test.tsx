import '@testing-library/jest-dom';
import { fireEvent, render, screen } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';

import { CompactEventDivider } from '../shared/CompactEventDivider';

vi.mock('react-i18next', async () => {
  const { default: en } = await import('@/locales/en/common.json');
  return {
    useTranslation: () => ({
      // Resolves keys against the real locale file (#3404, #3568) so tests
      // assert the text users actually see.
      t: (
        key: string,
        fallbackOrOptions?: string | { defaultValue?: string; count?: number },
      ) => {
        const value = key
          .split('.')
          .reduce<unknown>(
            (acc, part) =>
              acc && typeof acc === 'object'
                ? (acc as Record<string, unknown>)[part]
                : undefined,
            en,
          );
        if (typeof value !== 'string') {
          return typeof fallbackOrOptions === 'string'
            ? fallbackOrOptions
            : (fallbackOrOptions?.defaultValue ?? key);
        }
        const count =
          typeof fallbackOrOptions === 'object'
            ? fallbackOrOptions?.count
            : undefined;
        return count === undefined
          ? value
          : value.replace('{{count}}', String(count));
      },
    }),
  };
});

describe('CompactEventDivider', () => {
  it('renders compacted range previews without exposing internal ids', () => {
    render(
      <CompactEventDivider
        latestIncludedPreview="The explicit cache manager is in gemini/service.ts."
        condensedCount={7}
      />,
    );

    expect(screen.getByText('Context compressed above')).toBeInTheDocument();
    expect(
      screen.getByText(
        /The explicit cache manager is in gemini\/service\.ts\./,
      ),
    ).toBeInTheDocument();
    expect(screen.getByText('7 messages condensed')).toBeInTheDocument();
  });

  it('reveals the saved summary when expanded', () => {
    render(
      <CompactEventDivider
        latestIncludedPreview="Latest context"
        summary="Summary body goes here."
      />,
    );

    expect(screen.queryByText('Summary body goes here.')).not.toBeInTheDocument();

    fireEvent.click(
      screen.getByRole('button', { name: /Context compressed/i }),
    );

    expect(screen.getByText('Summary body goes here.')).toBeInTheDocument();
    expect(screen.getByText('Summary')).toBeInTheDocument();
  });
});
