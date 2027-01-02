import { render, screen, cleanup } from '@testing-library/react';
import { describe, it, expect, afterEach } from 'vitest';
import i18n from 'i18next';
import { EnvVarsForm } from '../EnvVarsForm';
import { TransportAdvancedFields } from '../TransportAdvancedFields';
import type { MCPServerEntity } from '@/models/chat';

// #3723: The env and header inputs of the MCP server dialog must announce
// accessible names in the active UI language. The shared test setup loads the
// real en and ko `common` resources, so switching the language here validates
// the production locale strings end to end.

const server: MCPServerEntity = {
  id: 'srv-a11n',
  name: 'a11n-server',
  isActive: true,
  transport: { type: 'stdio', command: 'npx', args: [], env: {} },
  createdAt: new Date(),
  updatedAt: new Date(),
};

const noop = () => {};

function renderEnvForm() {
  return render(
    <EnvVarsForm
      server={server}
      envVars={[{ id: 'env-1', key: 'API_KEY', value: 'secret' }]}
      setEnvVars={noop}
      handleAddEnvVar={noop}
      handleRemoveEnvVar={noop}
      handleUpdateEnvVar={noop}
    />,
  );
}

function renderHeaderFields() {
  return render(
    <TransportAdvancedFields
      customHeaders={[{ id: 'hdr-1', key: 'User-Agent', value: 'vitest' }]}
      handleAddHeader={noop}
      handleRemoveHeader={noop}
      handleUpdateHeader={noop}
      enableSSE={false}
      setEnableSSE={noop}
    />,
  );
}

describe('MCP server dialog accessible names (#3723)', () => {
  afterEach(async () => {
    cleanup();
    await i18n.changeLanguage('en');
  });

  it('announces env var inputs in the active language (Korean)', async () => {
    await i18n.changeLanguage('ko');
    renderEnvForm();
    expect(screen.getByLabelText('환경 변수 키')).toBeInTheDocument();
    expect(screen.getByLabelText('환경 변수 값')).toBeInTheDocument();
    expect(
      screen.queryByLabelText('Environment variable key'),
    ).not.toBeInTheDocument();
    expect(
      screen.queryByLabelText('Environment variable value'),
    ).not.toBeInTheDocument();
  });

  it('announces custom header inputs in the active language (Korean)', async () => {
    await i18n.changeLanguage('ko');
    renderHeaderFields();
    expect(screen.getByLabelText('사용자 지정 헤더 키')).toBeInTheDocument();
    expect(screen.getByLabelText('사용자 지정 헤더 값')).toBeInTheDocument();
    expect(
      screen.queryByLabelText('Custom header key'),
    ).not.toBeInTheDocument();
    expect(
      screen.queryByLabelText('Custom header value'),
    ).not.toBeInTheDocument();
  });

  it('keeps the English accessible names in the English locale', () => {
    renderEnvForm();
    renderHeaderFields();
    expect(
      screen.getByLabelText('Environment variable key'),
    ).toBeInTheDocument();
    expect(
      screen.getByLabelText('Environment variable value'),
    ).toBeInTheDocument();
    expect(screen.getByLabelText('Custom header key')).toBeInTheDocument();
    expect(screen.getByLabelText('Custom header value')).toBeInTheDocument();
  });
});