import { describe, expect, it } from 'vitest';
import fixture from './config-capability-v1.fixtures.json';
import { CONFIG_CAPABILITY_VERSION, configCapability } from './config-capability-v1';
import { buildCandidates, writableSelected } from './batch';
import { createWizard, reduceWizard } from './flow';

describe('config capability v1', () => {
  it('rejects unknown and malformed placeholders', () => {
    for (const value of ['<secret>', '<apiKey><unterminated']) {
      const profile = structuredClone(fixture.profiles.aider);
      expect(configCapability(profile, 'aider', 'openai', 'macos')).toBe('assisted');
      profile.modelProviders.openai.configWrite.fields[0].value = value;
      expect(configCapability(profile, 'aider', 'openai', 'macos')).toBe('manual');
    }
  });

  it('matches the fixture version', () => expect(CONFIG_CAPABILITY_VERSION).toBe(fixture.version));

  it('prefers the platform package configTarget over template.file and the app-level target', () => {
    const profile = structuredClone(fixture.profiles.moneyprinterturbo);
    // template.file 是个合法目标 → 包级值仍是 mac 路径 → assisted
    (profile.modelProviders.openai.configWrite as Record<string, unknown>).file = '~/.config/mpt/elsewhere.toml';
    expect(configCapability(profile, 'moneyprinterturbo', 'openai', 'macos')).toBe('assisted');
    // 包级值换成 Windows 路径（app 级与 template.file 都合法）→ macOS 上必须回到 manual：
    // 包级值优先于 template.file，说明不会用别的层把平台专属路径“救”回来。
    profile.packages[1].configTarget = '~/AppData/Roaming/MoneyPrinterTurbo/config.toml';
    expect(configCapability(profile, 'moneyprinterturbo', 'openai', 'macos')).toBe('manual');
  });

  it('falls back to the app-level target when no package declares one', () => {
    const profile = structuredClone(fixture.profiles.moneyprinterturbo);
    for (const pkg of profile.packages) delete (pkg as { configTarget?: string }).configTarget;
    // 无包级提供 → app 级（Windows AppData）在 macOS 上仍是 manual（现状行为不变）
    expect(configCapability(profile, 'moneyprinterturbo', 'openai', 'macos')).toBe('manual');
    expect(configCapability(profile, 'moneyprinterturbo', 'openai', 'windows')).toBe('manual');
  });

  for (const { appId, provider, platform, expected } of fixture.cases) {
    it(`${appId}/${provider}/${platform}: ${expected}`, () => {
      const profile = fixture.profiles[appId as keyof typeof fixture.profiles];
      const capability = configCapability(profile, appId, provider, platform);
      expect(capability).toBe(expected);
      const candidates = buildCandidates([{ appId }], fixture.profiles, provider, platform);
      expect(writableSelected(candidates, [appId])).toHaveLength(expected === 'assisted' ? 1 : 0);
      if (provider !== 'missing') {
        const wizard = reduceWizard(createWizard(), { type: 'PICK', providerId: provider, capability });
        expect(wizard.step).toBe(expected === 'assisted' ? 'C2' : 'MANUAL');
        if (expected !== 'assisted') expect(reduceWizard(wizard, { type: 'NEXT' }).step).toBe('MANUAL');
      }
    });
  }
});
