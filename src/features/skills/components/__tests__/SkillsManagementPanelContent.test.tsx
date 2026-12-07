import { createRef } from 'react';
import { render, screen } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';
import '@testing-library/jest-dom';
import { TooltipProvider } from '@/components/ui';
import { SkillsManagementPanelContent } from '../SkillsManagementPanelContent';

describe('SkillsManagementPanelContent', () => {
  it('exposes accessible names for the directory buttons and repository install input (#3188)', () => {
    render(
      <TooltipProvider>
        <SkillsManagementPanelContent
          dropZoneRef={createRef<HTMLDivElement>()}
          isDragging={false}
          openingDirectory={null}
          repoUrl=""
          verificationStatus="success"
          statusMessage={{ kind: 'success', text: 'Ready', tone: '' }}
          isInstallingGithub={false}
          isInstallingLocal={false}
          isResettingUserSkills={false}
          pluginSources={[]}
          removingPluginSourceId={null}
          systemDirectory="/app/system-skills"
          userDirectory="/home/user/skills"
          systemSkills={[]}
          userSkills={[]}
          onUpdatePluginSource={vi.fn()}
          onTogglePluginSourceEnabled={vi.fn()}
          onRemovePluginSource={vi.fn()}
          onRepoUrlChange={vi.fn()}
          onRefresh={vi.fn()}
          onViewInstalled={vi.fn()}
          onOpenDirectory={vi.fn()}
          onOpenResetDialog={vi.fn()}
          onGitHubInstall={vi.fn()}
        />
      </TooltipProvider>,
    );

    expect(
      screen.getByRole('button', { name: /open system skills directory/i }),
    ).toBeInTheDocument();
    expect(
      screen.getByRole('button', { name: /open user skills directory/i }),
    ).toBeInTheDocument();
    expect(
      screen.getByRole('textbox', { name: /install from a git repository/i }),
    ).toBeInTheDocument();
  });
});
