/**
 * C1→C2→C3→C4→C5→VERIFY 全流转（mock）：
 * 向导 reducer 驱动 + 真 invoke 入口（VITE_AIBOX_MOCK=1 走内存 mock）。
 * 覆盖：MANUAL 占位分流、key 校验守卫、C5 写入备份展示、VERIFY_OK 才推进、
 *       弱判定拒绝（ok 无文本）、模型拒绝 / 网络挂的人话错误。
 */
import { afterEach, describe, expect, it, vi } from "vitest";
import {
  createWizard,
  extractErrorCode,
  humanVerifyError,
  reduceWizard,
  runConfigWrite,
  runVerify,
  wizardKeyCheck,
  wizardModels,
  type WizardState,
} from "./flow";
import { reduce, createInitialState, type Event } from "../state";
import { setMockScenario } from "../net/mock";

vi.stubEnv("VITE_AIBOX_MOCK", "1");

afterEach(() => {
  setMockScenario("normal");
});

/** 驱动向导到 C3 粘贴了合法 key 的状态 */
function toC3WithKey(key: string): WizardState {
  let w = createWizard();
  w = reduceWizard(w, { type: "PICK", providerId: "openrouter", capability: "assisted" }); // C1→C2
  w = reduceWizard(w, { type: "NEXT" }); // C2→C3
  w = reduceWizard(w, { type: "SET_KEY", key });
  return w;
}

const GOOD_KEY = `sk-or-v1-${"a".repeat(64)}`;

describe("C1→C2→C3→C4→C5 流转", () => {
  it("完整走通：选路→陪跑→粘 key→选模型→写入", async () => {
    let w = createWizard();
    expect(w.step).toBe("C1");

    // C1 选 OpenRouter（完整路径）→ C2 陪跑
    w = reduceWizard(w, { type: "PICK", providerId: "openrouter", capability: "assisted" });
    expect(w.step).toBe("C2");
    expect(w.providerId).toBe("openrouter");

    // C2 → C3 粘贴 key
    w = reduceWizard(w, { type: "NEXT" });
    expect(w.step).toBe("C3");

    // C3 校验守卫：坏 key 不放行
    w = reduceWizard(w, { type: "SET_KEY", key: "oops" });
    expect(wizardKeyCheck(w)?.ok).toBe(false);
    w = reduceWizard(w, { type: "NEXT" });
    expect(w.step).toBe("C3");

    // 好 key → C4
    w = reduceWizard(w, { type: "SET_KEY", key: GOOD_KEY });
    expect(wizardKeyCheck(w)?.ok).toBe(true);
    w = reduceWizard(w, { type: "NEXT" });
    expect(w.step).toBe("C4");

    // C4 模型清单（registry mock 真数据 3 条）+ 选择守卫
    const metas = (await import("../net/mock")).mockRegistryApp("openclaw").modelProviders;
    w = reduceWizard(w, { type: "SET_META", metas: metas! });
    const models = wizardModels(w);
    expect(models.length).toBeGreaterThanOrEqual(3);
    expect(models[0]).toHaveProperty("priceHint");
    w = reduceWizard(w, { type: "NEXT" }); // 未选模型 → 不放行
    expect(w.step).toBe("C4");
    w = reduceWizard(w, { type: "SET_MODEL", model: models[0].id });
    w = reduceWizard(w, { type: "NEXT" });
    expect(w.step).toBe("C5");

    // C5 写入（mock：备份成功）
    w = reduceWizard(w, { type: "WRITE_START" });
    expect(w.writing).toBe(true);
    const out = await runConfigWrite({
      appId: "openclaw",
      provider: "openrouter",
      apiKey: GOOD_KEY,
      model: models[0].id,
    });
    w = reduceWizard(w, { type: "WRITE_DONE", ok: out.ok, backupPath: out.backupPath });
    expect(w.writeResult?.ok).toBe(true);
    expect(w.writeResult?.backupPath).toContain("openclaw.json5.bak.");
    expect(w.errorKey).toBeNull();
  });

  it("C1 选 MANUAL 路径 → MANUAL 占位（不装能用），BACK 回 C1", () => {
    let w = createWizard();
    for (const id of ["google", "claude-oauth", "ollama"]) {
      w = reduceWizard(w, { type: "PICK", providerId: id, capability: "manual" });
      expect(w.step).toBe("MANUAL");
      w = reduceWizard(w, { type: "BACK" });
      expect(w.step).toBe("C1");
    }
  });

  it("换 provider 重置 key/模型（防串号）", () => {
    let w = toC3WithKey(GOOD_KEY);
    w = reduceWizard(w, { type: "PICK", providerId: "anthropic", capability: "assisted" });
    expect(w.step).toBe("C2");
    expect(w.key).toBe("");
    expect(w.model).toBeNull();
  });

  it("C5 写入失败 → 人话 errorKey，可回退", () => {
    let w = createWizard();
    w = reduceWizard(w, { type: "PICK", providerId: "openrouter", capability: "assisted" });
    w = reduceWizard(w, { type: "NEXT", });
    w = reduceWizard(w, { type: "SET_KEY", key: GOOD_KEY });
    w = reduceWizard(w, { type: "NEXT" });
    w = reduceWizard(w, { type: "SET_MODEL", model: "m1" });
    w = reduceWizard(w, { type: "NEXT" });
    w = reduceWizard(w, { type: "WRITE_START" });
    w = reduceWizard(w, { type: "WRITE_FAIL", errorKey: "err.configFailed", errorCode: "CONFIG_FAILED" });
    expect(w.writeResult).toBeNull();
    expect(w.errorKey).toBe("err.configFailed");
    expect(w.errorCode).toBe("CONFIG_FAILED");
    w = reduceWizard(w, { type: "BACK" });
    expect(w.step).toBe("C4");
  });

  it("config_write 备份失败（config_write_fail 场景）→ runConfigWrite 拒绝", async () => {
    setMockScenario("config_write_fail");
    const out = await runConfigWrite({ appId: "openclaw", provider: "openrouter" });
    expect(out.ok).toBe(false);
    expect(out.errorKey).toBe("err.configFailed");
  });

  // 真机 P2：坏文件（CONFIG_PARSE）在**批量**路径上也要落到「原文件读不懂」，
  // 否则用户只看到「配置写入失败」，不知道文件有没有被动过。
  it("CONFIG_PARSE → 「原文件读不懂」而不是通用失败（批量同一入口）", async () => {
    setMockScenario("config_parse_fail");
    const out = await runConfigWrite({ appId: "openclaw", provider: "openrouter", apiKey: GOOD_KEY });
    expect(out.ok).toBe(false);
    expect(out.errorCode).toBe("CONFIG_PARSE");
    expect(out.errorKey).toBe("err.configParse");
    setMockScenario("normal");
  });
});

describe("VERIFY 流转与弱判定拒绝", () => {
  it("状态机：CONFIG → CONFIG_WRITTEN → VERIFY → VERIFY_OK → DONE", () => {
    let s = createInitialState();
    // 快进到 CONFIG（转移表前序已有 79 用例覆盖，这里只搭台）
    s = reduce(s, { type: "START_INSTALL" });
    s = reduce(s, {
      type: "SCAN_DONE",
      report: {
        os: { platform: "windows", version: "Windows 11", arch: "x64" },
        diskFreeGb: 100,
        memTotalGb: 16,
        node: { installed: false },
        git: { installed: true, version: "2.56.0" },
        python: { installed: true, version: "3.11.9" },
        vscode: { installed: true, version: "1.101.2" },
        wsl: { installed: false },
        installedApps: [],
        port18789: { occupied: false },
        checks: [],
      },
    });
    s = reduce(s, {
      type: "PLAN_READY",
      plan: {
        appId: "openclaw",
        nodes: [],
        dataPaths: [],
        tasks: [{ id: "t1", name: "x", version: "1", role: "target", phase: "download", status: "done" }],
        route: "global",
        channel: "ghfast.top",
        diskMb: 10,
        estMinutes: 1,
      },
    });
    s = reduce(s, { type: "CONFIRM" });
    s = reduce(s, { type: "BEGIN" });
    s = reduce(s, { type: "TASK_DONE", taskId: "t1", actualVersion: "1.0", probeStatus: "version" });
    s = reduce(s, { type: "ALL_DONE" });
    expect(s.status).toBe("CONFIG");

    s = reduce(s, { type: "CONFIG_WRITTEN", pathId: "openrouter" });
    expect(s.status).toBe("VERIFY");
    expect(s.configPathId).toBe("openrouter");

    // 未 VERIFY_OK 前绝不到 DONE
    const before = reduce(s, { type: "RESTART" } as Event);
    expect(before.status).toBe("VERIFY");

    s = reduce(s, { type: "VERIFY_OK" });
    expect(s.status).toBe("DONE");
    expect(s.verifyOk).toBe(true);
  });

  it("verify_send 成功 → ok + 文本 + 延迟", async () => {
    const r = await runVerify({ provider: "openrouter", apiKey: GOOD_KEY, model: "auto" });
    expect(r.ok).toBe(true);
    expect(r.text).toBe("OK");
    expect(typeof r.latencyMs).toBe("number");
  });

  it("弱判定拒绝：ok 但无文本 → 不算过（errWeak）", async () => {
    setMockScenario("verify_weak");
    const r = await runVerify({ provider: "openrouter", apiKey: GOOD_KEY });
    expect(r.ok).toBe(false);
    expect(r.errorKey).toBe("err.verifyWeak");
    expect(r.text).toBeUndefined();
  });

  it("模型拒绝（401）→ errKey 人话；网络挂 → errNet 人话", async () => {
    setMockScenario("verify_fail");
    const rej = await runVerify({ provider: "openrouter", apiKey: "sk-test-bad" });
    expect(rej.ok).toBe(false);
    expect(rej.errorKey).toBe("err.verifyKey");
    expect(rej.errorCode).toBe("VERIFY_HTTP_401");
    expect(rej.detail).toContain("401");

    setMockScenario("verify_net");
    const net = await runVerify({ provider: "openrouter", apiKey: GOOD_KEY });
    expect(net.ok).toBe(false);
    expect(net.errorKey).toBe("err.verifyNet");
    expect(net.errorCode).toBe("VERIFY_NET_FAIL");
    expect(net.detail).toContain("timed out");
  });

  it("humanVerifyError：未知错误回落 verifyFailed", () => {
    expect(humanVerifyError("something odd")).toBe("err.verifyFailed");
    expect(humanVerifyError(undefined)).toBe("err.verifyFailed");
  });

  it("humanVerifyError：按机器码分流（不再靠正则嗅字符串）", () => {
    // VERIFY_NET_FAIL 里没有 "network" 字样，旧版会误判成「通用失败」
    expect(humanVerifyError("VERIFY_NET_FAIL: could not reach")).toBe("err.verifyNet");
    expect(humanVerifyError("VERIFY_HTTP_401: rejected")).toBe("err.verifyKey");
    expect(humanVerifyError("VERIFY_EMPTY_TEXT: empty")).toBe("err.verifyWeak");
    expect(humanVerifyError("VERIFY_NO_KEY: missing")).toBe("err.verifyNoKey");
    expect(humanVerifyError("VERIFY_UNSUPPORTED_PROVIDER: none")).toBe("err.verifyUnsupported");
    expect(humanVerifyError("VERIFY_BAD_RESPONSE: not json")).toBe("err.verifyBadResponse");
    // 显式 code 优先于串
    expect(humanVerifyError("whatever", "VERIFY_HTTP_403")).toBe("err.verifyKey");
  });

  it("runVerify 的 detail 进界面前已脱敏（key 不外泄）", async () => {
    // 模拟服务商在错误体里回显 key（mock 场景的 error 串里塞进去）
    setMockScenario("verify_fail");
    const r = await runVerify({ provider: "openrouter", apiKey: "sk-ant-SECRET1234" });
    expect(r.ok).toBe(false);
    expect(r.detail).toBeDefined();
    // mock 的 verify_fail 场景带了一个 key 回显 → detail 必须已被掩掉
    expect(r.detail).not.toContain("sk-ant-ECHOED1234");
    expect(r.detail).toContain("sk-****1234");
  });

  it("extractErrorCode：从 'CODE: 人话' 形态取机器码", () => {
    expect(extractErrorCode("VERIFY_NET_FAIL: could not reach openrouter")).toBe("VERIFY_NET_FAIL");
    expect(extractErrorCode("plain english without code")).toBeUndefined();
    expect(extractErrorCode(undefined)).toBeUndefined();
  });
});

describe("C4 空远端模型列表", () => {
  it("远端数组为空时仍有可选的内置模型", () => {
    let w = createWizard();
    w = reduceWizard(w, { type: "PICK", providerId: "openrouter", capability: "assisted" });
    w = reduceWizard(w, { type: "SET_META", metas: { openrouter: { recommendedModels: [] } } });
    expect(wizardModels(w).length).toBeGreaterThan(0);
    expect(wizardModels(w)[0].name).not.toBe(wizardModels(w)[0].id);
  });
});

/**
 * 引导式手动（TokensHubs）：AiBOX 写不进它的配置，但**不能**把用户甩到「请手动配置」一句了事。
 *
 * 用户手里是聚合 key，少填那行 base URL 打官方地址必然 401 —— 那行地址才是这一步的关键信息。
 * 所以：capability=manual 也走完 C2→C5，只是 C5 不出「写入」按钮、改出「两行可粘配置」。
 */
describe("引导式手动（guidedManual）", () => {
  it("capability=manual 但 guidedManual → 仍然进 C2（不是 MANUAL 死胡同）", () => {
    const w = reduceWizard(createWizard(), { type: "PICK", providerId: "tokenshub", capability: "manual" });
    expect(w.step).toBe("C2");
    expect(w.providerId).toBe("tokenshub");
  });

  it("没有 guidedManual 的 manual 应用照旧走 MANUAL", () => {
    // openai 在 providers.ts 里没有 guidedManual；这里模拟「应用不支持写入」的官方 key 路径
    const w = reduceWizard(createWizard(), { type: "PICK", providerId: "openai", capability: "manual" });
    expect(w.step).toBe("MANUAL");
  });

  it("C2→C3→C4→C5 全通（key 走通用体检，不设假格式）", () => {
    let w = reduceWizard(createWizard(), { type: "PICK", providerId: "tokenshub", capability: "manual" });
    w = reduceWizard(w, { type: "NEXT" });
    expect(w.step).toBe("C3");
    // 太短 → 拦
    w = reduceWizard(w, { type: "SET_KEY", key: "abc" });
    expect(wizardKeyCheck(w)?.ok).toBe(false);
    w = reduceWizard(w, { type: "NEXT" });
    expect(w.step).toBe("C3");
    // 长度正常的串 → 放行。官方没公开 key 格式，所以**故意不做前缀/形态断言**：
    // 编一个 `sk-th-` 之类的规则，只会在官方换格式时误伤真 key。
    w = reduceWizard(w, { type: "SET_KEY", key: "a".repeat(64) });
    expect(wizardKeyCheck(w)?.ok).toBe(true);
    w = reduceWizard(w, { type: "NEXT" });
    expect(w.step).toBe("C4");
    // 不选模型不放行
    w = reduceWizard(w, { type: "NEXT" });
    expect(w.step).toBe("C4");
    w = reduceWizard(w, { type: "SET_MODEL", model: wizardModels(w)[0].id });
    w = reduceWizard(w, { type: "NEXT" });
    expect(w.step).toBe("C5");
    // 引导式手动没有「写入」结果，writeResult 保持 null
    expect(w.writeResult).toBeNull();
  });

  it("C5 回退与 C1 重置都正常（key 不残留）", () => {
    let w = reduceWizard(createWizard(), { type: "PICK", providerId: "tokenshub", capability: "manual" });
    w = reduceWizard(w, { type: "NEXT" });
    w = reduceWizard(w, { type: "SET_KEY", key: "b".repeat(64) });
    w = reduceWizard(w, { type: "NEXT" });
    w = reduceWizard(w, { type: "SET_MODEL", model: wizardModels(w)[0].id });
    w = reduceWizard(w, { type: "NEXT" });
    w = reduceWizard(w, { type: "BACK" });
    expect(w.step).toBe("C4");
    w = reduceWizard(w, { type: "PICK", providerId: "openai", capability: "assisted" });
    expect(w.key).toBe("");
    expect(w.model).toBeNull();
  });
});
