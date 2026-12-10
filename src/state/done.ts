/**
 * 完成页（S7）标题该说哪句话。
 *
 * 单独成函数是为了能测：「安裝完成。真的可以用。」是一句断言，不能无条件说。
 * 三条路都要降级成更诚实的说法：
 * - 版本没确认（probe 不是 version/mock）→ 原本就有两句「待确认」标题；
 * - 引导式手动（聚合 key）/ 用户跳过配置 → 应用装好了，但模型根本没接上；
 * - 有组件没装上 → 「有 N 项没成功」。
 */
export function doneTitleKey(args: {
  unverified: boolean;
  /** probe 结果是「本来就在」还是「这次刚装」——两句标题措辞不同 */
  probePresent: boolean;
  /** 应用装好了但模型没配置（configSkipped 且不是升级流程） */
  modelMissing: boolean;
  /** 没装上的组件数（跳过/失败） */
  skippedCount: number;
  /** 写了配置但用户没送成测试（跳过验证 / 网络不通后跳过）→ 「真的可以用」仍是断言 */
  notTested: boolean;
}): "s7.presentUnverified" | "s7.installUnverified" | "s7.titlePartial" | "s7.titleNoModel" | "s7.titleNotTested" | "s7.title" {
  if (args.unverified) {
    return args.probePresent ? "s7.presentUnverified" : "s7.installUnverified";
  }
  // 「有组件没装上」比「模型没配置」更严重、也更具体 → 先说没装上的（模型卡仍会显示）
  if (args.skippedCount > 0) return "s7.titlePartial";
  if (args.modelMissing) return "s7.titleNoModel";
  if (args.notTested) return "s7.titleNotTested";
  return "s7.title";
}
