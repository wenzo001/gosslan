import assert from "node:assert/strict";
import test from "node:test";
import { nextTick, ref } from "vue";
import { useStableValue } from "./useStableValue.ts";

/**
 * 稳定窗口的三条行为契约。
 *
 * 这些用例必须**能红**：把 `useStableValue` 里的窗口换成"立即提交"，第二条必红；
 * 把"同签名不重置计时"那行删掉，第三条必红。UI 层看到的是"页面闪不闪"，
 * 但那是结果，判据落在这里才有确定读数。
 */
const sleep = (ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms));

test("首次直接给当前值，不等窗口", () => {
  const source = ref("a");
  const stable = useStableValue(() => source.value, { stableMs: 40 });
  assert.equal(stable.value, "a");
});

test("新值要连续成立整个窗口才提交", async () => {
  const source = ref("a");
  const stable = useStableValue(() => source.value, { stableMs: 60 });
  source.value = "b";
  await nextTick();
  assert.equal(stable.value, "a", "窗口没到就提交了（等于没有稳定窗口）");
  await sleep(100);
  assert.equal(stable.value, "b");
});

test("同一状态被快照反复推来，不会把计时清零（否则永远提交不了）", async () => {
  const source = ref({ v: 1 });
  const stable = useStableValue(() => source.value, {
    stableMs: 60,
    signature: (value) => String(value.v),
  });
  source.value = { v: 2 };
  await nextTick();
  // 每 20ms 推一个**新对象、同签名**的值：真实场景就是每拍换引用的 peers 快照。
  for (let i = 0; i < 4; i += 1) {
    await sleep(20);
    source.value = { v: 2 };
    await nextTick();
  }
  assert.equal(stable.value.v, 2, "同值重复到达把窗口一直重置了");
});

test("urgent 命中立即提交（上线不能慢半拍）", async () => {
  const source = ref(false);
  const stable = useStableValue(() => source.value, {
    stableMs: 5000,
    signature: (value) => (value ? "1" : "0"),
    urgent: (value) => value === true,
  });
  source.value = true;
  await nextTick();
  assert.equal(stable.value, true, "上线被 5 秒窗口拖住了");
});

test("urgent 可以按「从无到有」判定：首次建链立即、之后切换仍走窗口", async () => {
  const source = ref<{ link: string | null }>({ link: null });
  const stable = useStableValue(() => source.value, {
    stableMs: 5000,
    signature: (value) => value.link ?? "",
    urgent: (value, previous) => previous.link === null && value.link !== null,
  });
  source.value = { link: "lan" };
  await nextTick();
  assert.equal(stable.value.link, "lan", "首次建链被窗口拖住（进页面两秒说不出连接方式）");
  source.value = { link: "relay" };
  await nextTick();
  assert.equal(stable.value.link, "lan", "链路切换跳过了稳定窗口（抖动会直接进界面）");
});
