/**
 * 系统通知（桌面通知中心）：**托盘常驻时唯一能让用户感知的通道**。
 *
 * **为什么必须有这一层**：AiBOX 的定位是「运行后收进托盘、长期在后台」。
 * 窗口关着时，界面里的黄条用户根本看不到 —— 只有桌面通知能穿过「窗口不在眼前」
 * 这一层。所以「有升级 / 有上新」必须能推到通知中心。
 *
 * 原则（体验优先）：
 * - **克制**：同一事件不重复通知（去重键由调用方给）
 * - **可关**：通知偏好关掉对应类别后一律不发
 * - **不打扰**：通知正文写人话，不写错误码/内部词
 */
import { isPermissionGranted, requestPermission, sendNotification } from "@tauri-apps/plugin-notification";
import { isMacPlatform } from "../platform";
import { isMock } from "../net/client";

/** 权限只申请一次（记在内存，避免每次都弹系统对话框） */
let asked = false;

/** 是否可以发系统通知（非 Tauri / mock → false，静默跳过） */
export async function canNotify(): Promise<boolean> {
  if (isMock()) return false;
  try {
    if (await isPermissionGranted()) return true;
    if (!asked) {
      asked = true;
      const res = await requestPermission();
      return res === "granted";
    }
    return false;
  } catch {
    return false;
  }
}

/**
 * 发一条系统通知。**返回是否真的投递出去了**。
 *
 * 为什么要有返回值：调用方要**投递成功后才标记「已提醒」**。
 * 旧版先标记再发送 → 用户拒授权或系统丢弃时，这条更新被永久吞掉。
 */
export async function notifyDesktop(title: string, body: string): Promise<boolean> {
  if (!(await canNotify())) return false;
  try {
    sendNotification({ title, body });
    return true;
  } catch {
    return false;
  }
}

/** 当前系统通知授权状态（设置页展示用；用户可能后来才允许） */
export async function notificationAllowed(): Promise<boolean> {
  return canNotify();
}

/**
 * 「AiBOX 现在在哪」的 i18n key（**按平台自适应**；文案在字典里，代码里不写死中文）。
 *
 * - Windows：右下角**任务栏图标区**（托盘）→ `tray.where.win`
 * - macOS：**菜单栏右上角**（macOS 没有右下角托盘；Tauri 托盘在 macOS 就是菜单栏图标）→ `tray.where.mac`
 *
 * 为什么返回 key 而不是文案：原来这里按 lang 参数拼中文/英文两套字符串，
 * 新语种一上就得改代码。现在只做「选哪个键」，翻译全部归 i18n。
 */
export type TrayWhereKey = "tray.where.win" | "tray.where.mac";

export function trayWhereKey(): TrayWhereKey {
  return isMacPlatform() ? "tray.where.mac" : "tray.where.win";
}
