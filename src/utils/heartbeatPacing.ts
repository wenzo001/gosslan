/**
 * 低内存档位 → 主窗口心跳周期（ms）。
 *
 * 与后端 `mem_shed::heartbeat_interval_for` **同一判据**：二档起降到 5 s，
 * 一档/观察档（以及退出档）必须回到 1 s。
 *
 * 为什么单独抽出来：后端现在每次档位变化（含退出档）都会 emit `mem-shed`，
 * 若前端在退出档忘了恢复，心跳会永远停在 5 s，而看门狗按 5 s 推导 15 s 才判停摆
 * —— 表面不报错，实际自愈/取证全被推迟。纯函数便于用测试钉住。
 */
export function heartbeatIntervalForLevel(level: number): number {
  return level >= 2 ? 5000 : 1000;
}
