import { render, screen, cleanup } from '@testing-library/react';
import { describe, it, expect, afterEach } from 'vitest';
import i18n from 'i18next';
import { HttpForm } from '../HttpForm';
import { MCPServerDialog } from '../../MCPServerDialog';
import type { MCPServerEntity } from '@/models/chat';

// #3724: The OAuth placeholders of the MCP server dialog must appear in the
// active UI language. HttpForm and the registry OAuth card of MCPServerDialog
// must resolve the SAME locale keys, so both show identical text. The shared
// test setup loads the real en and ko `common` resources.

const httpServer: MCPServerEntity = {
  id: 'srv-oauth',
  name: 'oauth-server',
  isActive: true,
  transport: { type: 'stdio', command: 'npx', args: [], env: {} },
  authentication: { type: 'oauth2.1' },
  createdAt: new Date(),
  updatedAt: new Date(),
};

const registryServer: MCPServerEntity = {
  ...httpServer,
  id: 'srv-registry-oauth',
  name: 'registry-oauth-server',
  metadata: { source: 'registry' },
};

const noop = () => {};

function renderHttpForm() {
  return render(
    <HttpForm
      draft={httpServer}
      setDraft={noop}
      server={httpServer}
      apiKey=""
      setApiKey={noop}
      customHeaders={[]}
      setCustomHeaders={noop}
      enableSSE={false}
      setEnableSSE={noop}
      urlParams={{}}
      setUrlParams={noop}
      showAdvanced={false}
      setShowAdvanced={noop}
      handleAddHeader={noop}
      handleRemoveHeader={noop}
      handleUpdateHeader={noop}
      authType="oauth2.1"
      setAuthType={noop}
      discoveryUrl=""
      setDiscoveryUrl={noop}
      authorizationEndpoint=""
      setAuthorizationEndpoint={noop}
      tokenEndpoint=""
      setTokenEndpoint={noop}
      clientId=""
      setClientId={noop}
      clientSecret=""
      setClientSecret={noop}
      scopes=""
      setScopes={noop}
      usePkce
      setUsePkce={noop}
    />,
  );
}

function renderRegistryDialog() {
  return render(
    <MCPServerDialog
      server={registryServer}
      onSave={async () => {}}
      onCancel={noop}
    />,
  );
}

describe('MCP server dialog OAuth placeholders (#3724)', () => {
  afterEach(async () => {
    cleanup();
    await i18n.changeLanguage('en');
  });

  it('localizes HttpForm OAuth placeholders in Korean', async () => {
    await i18n.changeLanguage('ko');
    renderHttpForm();
    expect(
      screen.getByPlaceholderText('예: slack-mcp-client-id'),
    ).toBeInTheDocument();
    expect(
      screen.getByPlaceholderText(
        '기밀 클라이언트를 사용하는 경우 클라이언트 시크릿을 입력하세요',
      ),
    ).toBeInTheDocument();
    expect(
      screen.getByPlaceholderText('예: search:read.public, chat:write'),
    ).toBeInTheDocument();
    expect(
      screen.queryByPlaceholderText('e.g. slack-mcp-client-id'),
    ).not.toBeInTheDocument();
    expect(
      screen.queryByPlaceholderText(
        'Enter client secret if using a confidential client',
      ),
    ).not.toBeInTheDocument();
    expect(
      screen.queryByPlaceholderText('e.g. search:read.public, chat:write'),
    ).not.toBeInTheDocument();
  });

  it('localizes the registry OAuth card placeholders in Korean (same shared keys)', async () => {
    await i18n.changeLanguage('ko');
    renderRegistryDialog();
    expect(
      screen.getByPlaceholderText('예: slack-mcp-client-id'),
    ).toBeInTheDocument();
    expect(
      screen.getByPlaceholderText(
        '기밀 클라이언트를 사용하는 경우 클라이언트 시크릿을 입력하세요',
      ),
    ).toBeInTheDocument();
    expect(
      screen.queryByPlaceholderText('e.g. slack-mcp-client-id'),
    ).not.toBeInTheDocument();
    expect(
      screen.queryByPlaceholderText(
        'Enter client secret if using a confidential client',
      ),
    ).not.toBeInTheDocument();
  });

  it('keeps the English placeholders in the English locale', () => {
    renderHttpForm();
    expect(
      screen.getByPlaceholderText('e.g. slack-mcp-client-id'),
    ).toBeInTheDocument();
    expect(
      screen.getByPlaceholderText(
        'Enter client secret if using a confidential client',
      ),
    ).toBeInTheDocument();
    expect(
      screen.getByPlaceholderText('e.g. search:read.public, chat:write'),
    ).toBeInTheDocument();
  });
});