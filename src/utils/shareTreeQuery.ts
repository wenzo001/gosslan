/**
 * 好友共享目录树的查询策略。
 *
 * 与群文件面板同一形状（见 `panelQuery`），但多带一件业务事实：
 * **这棵树是谁的**。`snapshot.friendId` 随数据一起缓存，下载时用它而不是当场读
 * `chat.activeConv` —— 切会话那一拍即使旧行还在一帧里，也只会向它自己的主人要文件。
 */
import type { ShareEntry } from "@/types";
import { panelQueryOptions } from "./panelQuery.ts";

export const SHARE_TREE_QUERY = "shareTree";

export interface ShareTreeSnapshot {
  friendId: string;
  entries: ShareEntry[];
  /** 是否还有下一页；新端可按 offset 继续加载，旧端可能只能提示截断。 */
  truncated: boolean;
  path: string;
  /** 缺省 = 旧端不支持分页；新端一定回显本次 offset。 */
  offset?: number;
}

export function shareTreeQueryOptions(
  friendId: string,
  fetcher: (friendId: string, path?: string, offset?: number) => Promise<{ entries: ShareEntry[]; truncated: boolean; path?: string; offset?: number }>,
) {
  return panelQueryOptions<ShareTreeSnapshot>(SHARE_TREE_QUERY, friendId, async (id) => {
    const tree = await fetcher(id);
    return { friendId: id, entries: tree.entries, truncated: tree.truncated, path: tree.path ?? "", offset: tree.offset };
  });
}
