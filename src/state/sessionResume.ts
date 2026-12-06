/**
 * 断点续装弹层的界面相位（纯函数，可 vitest 驱动）。
 *
 * **为什么要相位**：`继续` 需要先重建 install plan（拉 manifest + 体检 + 组计划），
 * 这是一次真实网络往返。旧版直接 `prepare().then(ok => ok && dispatch(...))` ——
 * 准备失败时**什么都不发生**：弹层还在、按钮还能点、屏幕上没有任何变化，
 * 用户只会以为「这个按钮坏了」并反复点。
 *
 * 现在：准备中 → 按钮禁用 + 文案「正在准备…」；失败 → 说人话并保留「重新开始」出口。
 */
export type ResumePhase = "asking" | "preparing" | "failed";

export type ResumePhaseEvent =
  | { type: "PREPARE" } // 用户点「继续」→ 开始重建计划
  | { type: "PREPARED" } // 准备成功（调用方随后 dispatch RESUME_SESSION）
  | { type: "FAILED" } // 准备失败（网络/目录不可用）→ 必须可见
  | { type: "RESET" }; // 弹层关闭/重新开始

export function createResumePhase(): ResumePhase {
  return "asking";
}

export function resumePhaseReduce(phase: ResumePhase, event: ResumePhaseEvent): ResumePhase {
  switch (event.type) {
    case "PREPARE":
      // 准备中重复点击不再发起第二轮（否则两个 prepare 竞态写同一份 plan）
      return phase === "preparing" ? phase : "preparing";
    case "PREPARED":
    case "RESET":
      return "asking";
    case "FAILED":
      return "failed";
  }
}

/** 「继续」按钮是否应禁用（准备中防连点双开） */
export function resumeBusy(phase: ResumePhase): boolean {
  return phase === "preparing";
}

/** 是否显示「准备失败」人话提示（点了没反应是最差的手感） */
export function resumeFailed(phase: ResumePhase): boolean {
  return phase === "failed";
}
