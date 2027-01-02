import { render, screen, cleanup } from '@testing-library/react';
import { describe, it, expect, afterEach } from 'vitest';
import i18n from 'i18next';
import { HttpForm } from '../HttpForm';
import { MCPServerDialog } from '../../MCPServerDialog';
import type { MCPServerEntity } from '@/models/chat';

// #3731: The OAuth labels/descriptions of the MCP server dialog must render in
// the active UI language. They previously went through t(...) with no locale
// entries, so every locale fell back to the English defaultValue. The shared
// test setup loads the real en and ko `common` resources, so these tests
// resolve the actual locale files (same pattern as #3724 OAuthPlaceholders).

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

describe('MCP server dialog OAuth labels (#3731)', () => {
  afterEach(async () => {
    cleanup();
    await i18n.changeLanguage('en');
  });

  it('localizes HttpForm OAuth labels and descriptions in Korean', async () => {
    await i18n.changeLanguage('ko');
    renderHttpForm();

    // authMethodLabel + oauthConfigHeader + clientSecretLabel + scopesLabel
    expect(screen.getByText('인증 방식')).toBeInTheDocument();
    expect(screen.getByText('OAuth 2.1 설정')).toBeInTheDocument();
    expect(screen.getByText('클라이언트 시크릿')).toBeInTheDocument();
    expect(screen.getByText('스코프')).toBeInTheDocument();
    // discoveryUrlLabel + the formerly hardcoded RFC 8414 description
    expect(screen.getByText('디스커버리 URL')).toBeInTheDocument();
    expect(
      screen.getByText(
        'RFC 8414 OAuth 인증 서버 메타데이터 엔드포인트입니다. (다른 입력보다 우선합니다.)',
      ),
    ).toBeInTheDocument();
    // usePkceEnabledDesc (usePkce is on in the fixture)
    expect(
      screen.getByText('클라이언트 시크릿이 없는 공개 클라이언트에 권장합니다.'),
    ).toBeInTheDocument();

    // The English strings must no longer leak into the Korean UI.
    expect(screen.queryByText('Authentication Method')).toBeNull();
    expect(screen.queryByText('OAuth 2.1 Configuration')).toBeNull();
    expect(screen.queryByText('Discovery URL')).toBeNull();
    expect(
      screen.queryByText(
        'RFC 8414 OAuth Authorization Server metadata endpoint (takes precedence).',
      ),
    ).toBeNull();
    expect(
      screen.queryByText('Recommended for public clients without a client secret.'),
    ).toBeNull();
  });

  it('localizes the registry OAuth card labels in Korean (same shared keys)', async () => {
    await i18n.changeLanguage('ko');
    renderRegistryDialog();

    expect(screen.getByText('OAuth 2.1 설정')).toBeInTheDocument();
    expect(screen.getByText('클라이언트 ID')).toBeInTheDocument();
    expect(screen.getByText('클라이언트 시크릿')).toBeInTheDocument();

    expect(screen.queryByText('OAuth 2.1 Configuration')).toBeNull();
    expect(screen.queryByText('Client Key (Client ID)')).toBeNull();
    expect(screen.queryByText('Client Secret')).toBeNull();
  });

  it('keeps the English OAuth labels in the English locale', () => {
    renderHttpForm();

    expect(screen.getByText('Authentication Method')).toBeInTheDocument();
    expect(screen.getByText('OAuth 2.1 Configuration')).toBeInTheDocument();
    expect(screen.getByText('Client Key (Client ID)')).toBeInTheDocument();
    expect(screen.getByText('Client Secret')).toBeInTheDocument();
    expect(screen.getByText('Scopes')).toBeInTheDocument();
    expect(
      screen.getByText(
        'RFC 8414 OAuth Authorization Server metadata endpoint (takes precedence).',
      ),
    ).toBeInTheDocument();
  });
});