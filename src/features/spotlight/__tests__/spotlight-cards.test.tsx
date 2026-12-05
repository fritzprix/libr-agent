import { fireEvent, render, screen } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';
import type { Spotlight } from '../types';
import { HubHintCard } from '../components/HubHintCard';
import { ReleaseSpotlightCard } from '../components/ReleaseSpotlightCard';

// #3272 S1.1: the long body is opt-in per test so the other cards keep
// seeing their normal (key-echoing) translator input.
const { tState, LONG_BODY } = vi.hoisted(() => ({
  tState: { longBody: false },
  LONG_BODY:
    'This tip has a much longer body than a short one, long enough that a text ' +
    'block without flex-1 could steal the width the action buttons need and ' +
    'force them to wrap onto a second line.',
}));

vi.mock('react-i18next', () => ({
  useTranslation: () => ({
    t: (key: string, options?: { defaultValue?: string; version?: string }) => {
      if (key === 'spotlight.releaseTitle' && options?.version) {
        return `What's new in v${options.version}`;
      }
      if (tState.longBody && key.endsWith('.body')) {
        return LONG_BODY;
      }
      return options?.defaultValue || key;
    },
  }),
}));

const tip: Spotlight = {
  id: 'starter-tasks',
  sinceVersion: '0.9.10',
  titleKey: 'spotlight.items.starterTasks.title',
  bodyKey: 'spotlight.items.starterTasks.body',
  ctaLabelKey: 'spotlight.items.starterTasks.cta',
  href: { type: 'route', path: '/scheduled-tasks' },
  surfaces: ['release', 'hub'],
  priority: 1,
};

describe('ReleaseSpotlightCard', () => {
  it('renders items and invokes CTA / dismiss handlers', () => {
    const onCta = vi.fn();
    const onDismissAll = vi.fn();

    render(
      <ReleaseSpotlightCard
        appVersion="0.9.21"
        items={[tip]}
        onCta={onCta}
        onDismissAll={onDismissAll}
      />,
    );

    expect(screen.getByTestId('release-spotlight-card')).toBeInTheDocument();
    expect(
      screen.getByText("What's new in v0.9.21"),
    ).toBeInTheDocument();

    fireEvent.click(
      screen.getByRole('button', {
        name: 'spotlight.items.starterTasks.cta',
      }),
    );
    expect(onCta).toHaveBeenCalledWith(tip);

    fireEvent.click(screen.getAllByRole('button', { name: 'Dismiss' })[0]!);
    expect(onDismissAll).toHaveBeenCalled();
  });

  it('renders nothing when items are empty', () => {
    const { container } = render(
      <ReleaseSpotlightCard
        appVersion="0.9.21"
        items={[]}
        onCta={vi.fn()}
        onDismissAll={vi.fn()}
      />,
    );
    expect(container).toBeEmptyDOMElement();
  });
});

describe('HubHintCard', () => {
  it('renders tip and invokes CTA / next / hide', () => {
    const onCta = vi.fn();
    const onNext = vi.fn();
    const onHide = vi.fn();

    render(
      <HubHintCard tip={tip} onCta={onCta} onNext={onNext} onHide={onHide} />,
    );

    expect(screen.getByTestId('hub-hint-card')).toBeInTheDocument();

    fireEvent.click(
      screen.getByRole('button', {
        name: 'spotlight.items.starterTasks.cta',
      }),
    );
    expect(onCta).toHaveBeenCalledWith(tip);

    fireEvent.click(screen.getByRole('button', { name: 'Next tip' }));
    expect(onNext).toHaveBeenCalled();

    fireEvent.click(screen.getByRole('button', { name: 'Hide' }));
    expect(onHide).toHaveBeenCalled();
  });

  it('keeps the action buttons on one row for a long tip body', () => {
    tState.longBody = true;
    try {
      render(
        <HubHintCard
          tip={tip}
          onCta={vi.fn()}
          onNext={vi.fn()}
          onHide={vi.fn()}
        />,
      );
    } finally {
      tState.longBody = false;
    }

    // With the opt-in long body, the mocked translator renders it for *.body.
    const bodyParagraph = screen.getByText(LONG_BODY);
    expect(bodyParagraph).toBeInTheDocument();

    // Text block must be able to grow and shrink (flex-1 + min-w-0) so the
    // long body wraps instead of squeezing the buttons.
    const textBlock = bodyParagraph.parentElement?.parentElement;
    expect(textBlock?.className).toContain('flex-1');
    expect(textBlock?.className).toContain('min-w-0');

    // Button row must never shrink and must never wrap: one row at any
    // body length.
    const buttonRow = screen
      .getByRole('button', { name: 'Next tip' })
      .parentElement as HTMLElement;
    expect(buttonRow.className).toContain('shrink-0');
    expect(buttonRow.className).not.toContain('flex-wrap');

    // The row layout follows the card's own width (#3266 owner decision):
    // a `@container` wrapper drives `@xl:` container queries, not window
    // breakpoints.
    const card = screen.getByTestId('hub-hint-card');
    expect(card.parentElement?.className).toContain('@container');
    expect(card.className).toContain('@xl:flex-row');
    expect(card.className).not.toMatch(/\bsm:/);
    expect(buttonRow.className).toContain('@xl:self-center');
    expect(buttonRow.className).not.toMatch(/\bsm:/);
  });
});
