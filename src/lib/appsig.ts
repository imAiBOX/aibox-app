/**
 * 「这个应用没有 Apple 签名」提示的纯逻辑（2026-12-09 F2 裁决：做）。
 *
 * 为什么需要（真机实测）：从 Releases 直装的 macOS 应用里，一部分是 **adhoc 签名**
 * （`concat`）或**根本没有签名**（`chainner`）。这类应用双击会被 Gatekeeper 拦下，
 * 弹一句英文「无法打开，因为 Apple 无法验证」——小白会以为是我们装坏了。
 *
 * 我们**不绕过系统**（不跑 `xattr -d`、不改 spctl 库），只做两件事：
 * 1. 如实说「这个应用开发者没做苹果签名」；
 * 2. 给出「一次性」的打开路径（右键 → 打开 / 系统设置 → 隐私与安全性 → 仍要打开）。
 *
 * 公证（notarized / developerid）一律不提示——那是正常应用，多说一句只是噪音。
 */

import type { SignatureInfo } from "../net/client";

/** 需要在完成页提示的签名状态；其余（含 unknown）不提示 */
export type SignatureNotice = "adhoc" | "unsigned";

export function signatureNotice(info: SignatureInfo | null | undefined): SignatureNotice | null {
  if (!info) return null;
  if (info.state === "adhoc") return "adhoc";
  if (info.state === "unsigned") return "unsigned";
  return null;
}

/**
 * 从任务里挑出「要检查签名的那条命令」。
 *
 * 优先目标应用自己的 probe（它才指向用户实际会双击的那个 `.app`），
 * 没有目标任务时退回第一条带 probe 的任务（单包应用很常见）。
 * 全都没有 → null（纯 CLI 应用，不提示）。
 */
export function signatureProbeCmd(
  tasks: { role?: string; spec?: { probe?: { cmd: string } } }[],
): string | null {
  const withProbe = tasks.filter((t) => t.spec?.probe?.cmd);
  const target = withProbe.find((t) => t.role === "target") ?? withProbe[0];
  return target?.spec?.probe?.cmd ?? null;
}
