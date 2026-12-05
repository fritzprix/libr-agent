import { fireEvent, render, screen } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';
import '@testing-library/jest-dom/vitest';

import en from '@/locales/en/common.json';
import type { PluginSourceOverview } from '@/types/skills';
import { PluginSourcesList } from '../PluginSourcesList';

function lookupEn(path: string): string | undefined {
  let cur: unknown = en;
  for (const part of path.split('.')) {
    if (typeof cur !== 'object' || cur === null) return undefined;
    cur = (cur as Record<string, unknown>)[part];
  }
  return typeof cur === 'string' ? cur : undefined;
}

vi.mock('react-i18next', () => ({
  useTranslation: () => ({
    // Resolves keys and i18next-style `_one`/`_other` plurals against the
    // real en locale so count labels are tested as shipped (#3279 S1.2).
    t: (
      key: string,
      fallback?: string | { defaultValue?: string; [k: string]: unknown },
    ) => {
      const opts = typeof fallback === 'object' && fallback !== null ? fallback : undefined;
      let text = lookupEn(key);
      if (text === undefined) {
        text = typeof fallback === 'string' ? fallback : opts?.defaultValue;
      }
      if (text === undefined) return key;
      const count = opts && typeof opts.count === 'number' ? opts.count : undefined;
      if (count !== undefined) {
        const plural = lookupEn(`${key}_${count === 1 ? 'one' : 'other'}`);
        if (plural !== undefined) text = plural;
      }
      if (opts) {
        text = text.replace(/\{\{(\w+)\}\}/g, (_m, name: string) =>
          opts[name] === undefined ? '' : String(opts[name]),
        );
      }
      return text;
    },
  }),
}));

function source(
  overrides: Partial<PluginSourceOverview> = {},
): PluginSourceOverview {
  return {
    id: 'plugin-aabbccddeeff0011',
    sourceUrl: 'https://github.com/example/plugin',
    skillNames: ['demo'],
    hookEvents: ['SessionStart', 'SessionEnd', 'PostToolUseFailure'],
    hooksApproved: true,
    enabled: true,
    agentCount: 2,
    mcpServerCount: 1,
    commandCount: 3,
    hookCount: 2,
    ...overrides,
  };
}

describe('PluginSourcesList hook status markers', () => {
  it('shows executed marker for supported events and not-supported marker for unsupported events', () => {
    render(
      <PluginSourcesList
        sources={[source()]}
        isBusy={false}
        removingId={null}
        onUpdate={vi.fn()}
        onToggleEnabled={vi.fn()}
        onRemove={vi.fn()}
      />,
    );

    // The details button expands the source row.
    fireEvent.click(screen.getByRole('button', { name: 'Details' }));

    expect(screen.getByText('SessionStart')).toBeInTheDocument();
    expect(screen.getByText('SessionEnd')).toBeInTheDocument();
    expect(screen.getAllByText(/Executed/)).toHaveLength(2);
    expect(screen.getByText('PostToolUseFailure')).toBeInTheDocument();
    expect(screen.getByText(/Not supported/)).toBeInTheDocument();
  });
});

// #2927: the enable toggle flips one plugin without downloading it again.
describe('PluginSourcesList enabled state (#2927)', () => {
  it('offers to disable an enabled plugin and reports the target', () => {
    const onToggleEnabled = vi.fn();
    render(
      <PluginSourcesList
        sources={[source()]}
        isBusy={false}
        removingId={null}
        onUpdate={vi.fn()}
        onToggleEnabled={onToggleEnabled}
        onRemove={vi.fn()}
      />,
    );

    const toggle = screen.getByRole('button', { name: 'Disable plugin' });
    expect(toggle).toHaveAttribute('aria-pressed', 'true');
    fireEvent.click(toggle);
    expect(onToggleEnabled).toHaveBeenCalledWith(
      'plugin-aabbccddeeff0011',
      false,
    );
  });

  it('shows a disabled plugin as disabled and offers to enable it', () => {
    render(
      <PluginSourcesList
        sources={[source({ enabled: false })]}
        isBusy={false}
        removingId={null}
        onUpdate={vi.fn()}
        onToggleEnabled={vi.fn()}
        onRemove={vi.fn()}
      />,
    );

    expect(screen.getByText('disabled')).toBeInTheDocument();
    expect(
      screen.getByRole('button', { name: 'Enable plugin' }),
    ).toBeInTheDocument();
  });
});

// #3279: the toggle states its state and when it takes effect.
describe('PluginSourcesList toggle labeling (#3279)', () => {
  it('shows a text label and the next-session hint on the toggle', () => {
    render(
      <PluginSourcesList
        sources={[source()]}
        isBusy={false}
        removingId={null}
        onUpdate={vi.fn()}
        onToggleEnabled={vi.fn()}
        onRemove={vi.fn()}
      />,
    );

    expect(screen.getByRole('button', { name: 'Disable plugin' })).toHaveTextContent(
      'Enabled',
    );
    expect(
      screen.getByText('Applies from the next session'),
    ).toBeInTheDocument();
  });
});

// #3279: every part the plugin ships is counted on the row.
describe('PluginSourcesList part counts (#3279)', () => {
  it('shows skills, agents, servers, commands, and hooks counts without expanding', () => {
    render(
      <PluginSourcesList
        sources={[source()]}
        isBusy={false}
        removingId={null}
        onUpdate={vi.fn()}
        onToggleEnabled={vi.fn()}
        onRemove={vi.fn()}
      />,
    );

    expect(screen.getByText('1 skill · 2 agents · 1 MCP server · 3 commands · 2 hooks')).toBeInTheDocument();
  });
});

// #3279: removal confirms first and lists what it deletes.
describe('PluginSourcesList removal confirmation (#3279)', () => {
  it('asks before removing and lists the parts the removal deletes', () => {
    const onRemove = vi.fn();
    render(
      <PluginSourcesList
        sources={[source()]}
        isBusy={false}
        removingId={null}
        onUpdate={vi.fn()}
        onToggleEnabled={vi.fn()}
        onRemove={onRemove}
      />,
    );

    fireEvent.click(screen.getByRole('button', { name: 'Remove plugin' }));

    // Nothing is removed before the user confirms.
    expect(onRemove).not.toHaveBeenCalled();
    expect(screen.getByText('Remove this plugin?')).toBeInTheDocument();
    expect(
      screen.getByText('Removing a plugin deletes everything it installed:'),
    ).toBeInTheDocument();
    expect(screen.getAllByText('1 skill').length).toBeGreaterThan(0);
    expect(screen.getAllByText('2 agents').length).toBeGreaterThan(0);
    expect(screen.getAllByText('1 MCP server').length).toBeGreaterThan(0);
    expect(screen.getByText('the plugin data folder')).toBeInTheDocument();
    expect(
      screen.getByText('the stored config and secure values'),
    ).toBeInTheDocument();

    const actionButtons = screen.getAllByRole('button', {
      name: 'Remove plugin',
    });
    fireEvent.click(actionButtons[actionButtons.length - 1]);
    expect(onRemove).toHaveBeenCalledWith('plugin-aabbccddeeff0011');
  });

  it('removes nothing when the dialog is cancelled', () => {
    const onRemove = vi.fn();
    render(
      <PluginSourcesList
        sources={[source()]}
        isBusy={false}
        removingId={null}
        onUpdate={vi.fn()}
        onToggleEnabled={vi.fn()}
        onRemove={onRemove}
      />,
    );

    fireEvent.click(screen.getByRole('button', { name: 'Remove plugin' }));
    fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
    expect(onRemove).not.toHaveBeenCalled();
  });
});

// #2921: manifest metadata from `.claude-plugin/plugin.json` must be shown
// instead of the raw source id.
describe('PluginSourcesList plugin manifest display (#2921)', () => {
  it('shows the manifest name, version, and description', () => {
    render(
      <PluginSourcesList
        sources={[
          source({
            pluginName: 'superpowers',
            pluginVersion: '1.2.3',
            pluginDescription: 'Skills for agents',
          }),
        ]}
        isBusy={false}
        removingId={null}
        onUpdate={vi.fn()}
        onToggleEnabled={vi.fn()}
        onRemove={vi.fn()}
      />,
    );

    expect(screen.getByText('superpowers')).toBeInTheDocument();
    expect(screen.getByText('v1.2.3')).toBeInTheDocument();
    expect(screen.getByText('Skills for agents')).toBeInTheDocument();
    expect(
      screen.queryByText('plugin-aabbccddeeff0011'),
    ).not.toBeInTheDocument();
  });

  it('falls back to the source id when the plugin has no manifest', () => {
    render(
      <PluginSourcesList
        sources={[source()]}
        isBusy={false}
        removingId={null}
        onUpdate={vi.fn()}
        onToggleEnabled={vi.fn()}
        onRemove={vi.fn()}
      />,
    );

    expect(screen.getByText('plugin-aabbccddeeff0011')).toBeInTheDocument();
  });
});

describe('PluginSourcesList accessibility (#3213)', () => {
  it('exposes accessible name and tooltip on the remove button', () => {
    render(
      <PluginSourcesList
        sources={[source()]}
        isBusy={false}
        removingId={null}
        onUpdate={vi.fn()}
        onToggleEnabled={vi.fn()}
        onRemove={vi.fn()}
      />,
    );

    const removeButton = screen.getByRole('button', { name: 'Remove plugin' });
    expect(removeButton).toHaveAttribute('title', 'Remove plugin');
  });

  it('toggles aria-expanded on the details button', () => {
    render(
      <PluginSourcesList
        sources={[source()]}
        isBusy={false}
        removingId={null}
        onUpdate={vi.fn()}
        onToggleEnabled={vi.fn()}
        onRemove={vi.fn()}
      />,
    );

    const detailsButton = screen.getByRole('button', { name: 'Details' });
    expect(detailsButton).toHaveAttribute('aria-expanded', 'false');

    fireEvent.click(detailsButton);
    expect(detailsButton).toHaveAttribute('aria-expanded', 'true');

    fireEvent.click(detailsButton);
    expect(detailsButton).toHaveAttribute('aria-expanded', 'false');
  });
});

// #3279: an empty list teaches how to install; standalone skills get their
// own group.
describe('PluginSourcesList empty state and standalone skills (#3279)', () => {
  it('shows an install hint when nothing is installed', () => {
    render(
      <PluginSourcesList
        sources={[]}
        isBusy={false}
        removingId={null}
        onUpdate={vi.fn()}
        onToggleEnabled={vi.fn()}
        onRemove={vi.fn()}
      />,
    );

    expect(
      screen.getByText(/No plugins installed yet/),
    ).toBeInTheDocument();
  });

  it('lists standalone skills in their own group', () => {
    render(
      <PluginSourcesList
        sources={[]}
        isBusy={false}
        removingId={null}
        standaloneSkills={['lonely-skill']}
        onUpdate={vi.fn()}
        onToggleEnabled={vi.fn()}
        onRemove={vi.fn()}
      />,
    );

    expect(screen.getByText('Standalone skills')).toBeInTheDocument();
    expect(screen.getByText('lonely-skill')).toBeInTheDocument();
  });
});