import { render, screen, fireEvent } from '@testing-library/react';
import { beforeAll, describe, it, expect, vi } from 'vitest';
import '@testing-library/jest-dom/vitest';
import FileAttachment from '../FileAttachment';

// Radix Tooltip measures its content with ResizeObserver, which jsdom lacks.
beforeAll(() => {
  if (!('ResizeObserver' in globalThis)) {
    (globalThis as Record<string, unknown>).ResizeObserver = class {
      observe(): void {}
      unobserve(): void {}
      disconnect(): void {}
    };
  }
});

// Mock Button to avoid shadcn complexity if needed, but integration test is better
// However, Button uses Radix Slot, which might be complex.
// For now, let's try rendering the real component.

// Mock react-i18next to simulate interpolation
// Mock react-i18next to simulate interpolation
vi.mock('react-i18next', () => ({
  useTranslation: () => ({
    t: (key: string, second?: unknown, third?: unknown) => {
      // Support t(key, defaultValue, options) and t(key, { ...values, defaultValue })
      // with {{placeholder}} interpolation (e.g. {{name}}, {{size}}).
      const opts = (
        typeof second === 'object' && second !== null ? second : third
      ) as Record<string, unknown> | undefined;
      const defaultValue =
        typeof second === 'string'
          ? second
          : typeof opts?.defaultValue === 'string'
            ? (opts.defaultValue as string)
            : undefined;
      let out = defaultValue ?? key;
      if (opts) {
        for (const [k, v] of Object.entries(opts)) {
          out = out.replace(`{{${k}}}`, String(v));
        }
      }
      return out;
    },
  }),
}));

describe('FileAttachment', () => {
  const mockFiles = [
    { name: 'test.txt', content: 'hello' },
    { name: 'image.png', content: 'world' },
  ];
  const mockOnRemove = vi.fn();
  const mockOnAdd = vi.fn();

  it('renders attached files', () => {
    render(
      <FileAttachment
        files={mockFiles}
        onRemove={mockOnRemove}
        onAdd={mockOnAdd}
      />
    );

    expect(screen.getByText('test.txt')).toBeInTheDocument();
    expect(screen.getByText('image.png')).toBeInTheDocument();
  });

  it('states the size limit in the attach tooltip when maxFileSize is set', async () => {
    render(
      <FileAttachment
        files={[]}
        onAdd={mockOnAdd}
        compact
        maxFileSize={50}
      />,
    );

    fireEvent.focus(screen.getByLabelText('Attach files'));

    const tooltips = await screen.findAllByText(
      'Up to 50 MB · docs, images, audio',
    );
    expect(tooltips.length).toBeGreaterThan(0);
  });

  it('falls back to the plain attach label without maxFileSize', async () => {
    render(<FileAttachment files={[]} onAdd={mockOnAdd} compact />);

    fireEvent.focus(screen.getByLabelText('Attach files'));

    const labels = await screen.findAllByText('Attach files');
    expect(labels.length).toBeGreaterThan(0);
  });

  it('buttons should have accessible labels', () => {
    render(
      <FileAttachment
        files={mockFiles}
        onRemove={mockOnRemove}
        onAdd={mockOnAdd}
      />
    );

    // Remove buttons should have specific, file-related accessible names for screen readers.
    // We mocked react-i18next to correctly substitute the {{name}} parameter.
    const listItems = screen.getAllByRole('listitem');
    expect(listItems.length).toBe(2);

    expect(screen.getByRole('button', { name: 'Remove test.txt' })).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Remove image.png' })).toBeInTheDocument();
  });

  it('prefers an explicit accept attribute override', () => {
    const { container } = render(
      <FileAttachment
        files={mockFiles}
        onRemove={mockOnRemove}
        onAdd={mockOnAdd}
        accept="image/*,audio/*"
      />
    );

    expect(container.querySelector('input[type="file"]')).toHaveAttribute(
      'accept',
      'image/*,audio/*',
    );
  });
});
