import { test } from "node:test";
import assert from "node:assert/strict";
import {
  shouldAutoOpenTodoHelp,
  readTodoHelpSeen,
  markTodoHelpSeen,
  TODO_HELP_SEEN_KEY,
  type TodoHelpAutoInput,
} from "./todoHelp.ts";
import { createSafeStorage } from "./safeStorage.ts";

function base(over: Partial<TodoHelpAutoInput> = {}): TodoHelpAutoInput {
  return {
    open: true,
    standalone: false,
    groupId: "g1",
    seen: false,
    hasFocusTarget: false,
    draft: false,
    loadError: false,
    visible: true,
    focused: true,
    ...over,
  };
}

test("shouldAutoOpenTodoHelp 真值表：正常首开自动展开", () => {
  assert.equal(shouldAutoOpenTodoHelp(base()), true);
  assert.equal(shouldAutoOpenTodoHelp(base({ standalone: true, open: false })), true);
});

test("shouldAutoOpenTodoHelp：每个阻塞条件都阻止展开", () => {
  assert.equal(shouldAutoOpenTodoHelp(base({ seen: true })), false);
  assert.equal(shouldAutoOpenTodoHelp(base({ hasFocusTarget: true })), false);
  assert.equal(shouldAutoOpenTodoHelp(base({ draft: true })), false);
  assert.equal(shouldAutoOpenTodoHelp(base({ loadError: true })), false);
  assert.equal(shouldAutoOpenTodoHelp(base({ visible: false })), false);
  assert.equal(shouldAutoOpenTodoHelp(base({ focused: false })), false);
  assert.equal(shouldAutoOpenTodoHelp(base({ groupId: null })), false);
  assert.equal(shouldAutoOpenTodoHelp(base({ open: false })), false);
  assert.equal(shouldAutoOpenTodoHelp(base({ standalone: true, groupId: null, open: false })), false);
});

test("todoHelp seen：展开即记与读取", () => {
  const map = new Map<string, string>();
  const storage = createSafeStorage({
    getItem: (k) => map.get(k) ?? null,
    setItem: (k, v) => {
      map.set(k, v);
    },
    removeItem: (k) => {
      map.delete(k);
    },
  });
  assert.equal(readTodoHelpSeen(storage), false);
  assert.equal(markTodoHelpSeen(storage), true);
  assert.equal(map.get(TODO_HELP_SEEN_KEY), "1");
  assert.equal(readTodoHelpSeen(storage), true);
  const throwing = {
    get() {
      throw new Error("boom");
    },
    set() {
      throw new Error("boom");
    },
    remove() {
      throw new Error("boom");
    },
  };
  assert.equal(readTodoHelpSeen(throwing), false);
  assert.equal(markTodoHelpSeen(throwing), false);
});
