<script setup lang="ts">
import Icon from "@/components/ui/Icon.vue";
import { computed, ref, watch } from "vue";
import { useAppStore } from "@/stores/useAppStore";
import { useChatStore } from "@/stores/useChatStore";
import SettingsGroup from "@/components/settings/SettingsGroup.vue";
import SelfAvatar from "@/components/SelfAvatar.vue";
import AvatarPresetDialog from "@/components/settings/AvatarPresetDialog.vue";
import { AVATAR_INPUT_LIMIT_MB, AVATAR_INPUT_MAX_BYTES, AVATAR_SIZE, pickAvatarJpeg } from "@/utils/avatarImage";
import { AVATAR_PAIRS, avatarPresetDataUrl, avatarSeedFor, parseAvatarPreset, type AvatarSeed } from "@/utils/avatarSeed";
import { t } from "@/i18n";
import { useSubmitGuard } from "@/composables/useSubmitGuard";
import { useImeEnterGuard } from "@/composables/useImeEnterGuard";
import { nicknameSchema, MAX_NICKNAME_CHARS } from "@/utils/validation";
import CharCounter from "@/components/ui/CharCounter.vue";
import { adoptRemoteDraft } from "@/utils/draftGuard";

const props = defineProps<{ active: boolean; reloadToken?: number }>();

const app = useAppStore();
const chat = useChatStore();
/** 失焦保存与回车/头像上传可能同时发生：只放行一次 updateProfile。 */
const { busy: savingProfile, run: runProfileSave } = useSubmitGuard();

const nickname = ref("");
const avatar = ref<string | null>(null);
/** 两个草稿的基线：`draft !== baseline` = 用户改过还没保存（用户 2026-11-25）。 */
const nicknameBaseline = ref("");
const avatarBaseline = ref<string | null>(null);
const avatarInput = ref<HTMLInputElement | null>(null);
const presetOpen = ref(false);

/** 打开选择器时的落点：上次选的预设原样还原，否则就是这台设备的系统默认脸。 */
const presetInitial = computed<AvatarSeed>(
  () =>
    parseAvatarPreset(avatar.value) ??
    avatarSeedFor(app.device?.device_id || app.device?.nickname || null) ??
    AVATAR_PAIRS[0]!,
);

function syncFromDevice(force = false) {
  // 草稿闸门（用户 2026-11-25）：设备资料是**异步**到位的（`app.init()` /
  // `updateProfile()` / 「恢复默认」都会改它），而 `device` 对象在某些刷新路径上
  // 会被整体替换。用户正在打昵称时，那些刷新不许把输入吞掉 —— 只跟随"没被动过"的草稿。
  const n = adoptRemoteDraft({
    draft: nickname.value,
    baseline: nicknameBaseline.value,
    remote: app.device?.nickname ?? "",
    force,
  });
  nickname.value = n.draft;
  nicknameBaseline.value = n.baseline;
  const a = adoptRemoteDraft({
    draft: avatar.value,
    baseline: avatarBaseline.value,
    remote: app.device?.avatar ?? null,
    force,
  });
  avatar.value = a.draft;
  avatarBaseline.value = a.baseline;
}
watch(() => [props.active, props.reloadToken], () => {
  // 切到本分区 / 设置窗口重载：无条件从设备资料预填（上一次的草稿不带走）
  if (props.active) syncFromDevice(true);
}, { immediate: true });
/**
 * 设备信息是**异步**到位的（`app.init()` / `updateProfile()` / 「恢复默认」都会改它），
 * 只在 active/reloadToken 变化时同步会漏掉这些时刻 —— 独立设置窗口一开场
 * 就会把空昵称、null 头像写进 ref，之后再不更新（用户看到"名字和头像不对劲"）。
 * 但这里**不能无条件覆盖**：用户可能正在输入昵称 —— 交给 `adoptRemoteDraft`
 * 判「草稿动过没有」，动过就保留用户输入。
 */
watch(() => [app.device?.nickname, app.device?.avatar], () => {
  if (props.active) syncFromDevice();
});

/**
 * 落库并让 store 成为唯一真相：`app.updateProfile` 的返回值就是新的 `device`，
 * 上面那条 device 字段的 watch 会把两个 ref 重同步成**后端确认过的值**（含截断/改名）。
 * "没变化就不发"这条保留：省一次广播，也避免每次失焦都给一条"已保存"。
 */
async function persistProfile(name: string) {
  if (name === app.device?.nickname && avatar.value === app.device?.avatar) return;
  await runProfileSave(async () => {
    await app.updateProfile(name, avatar.value);
    // 后端可能做过规整/截断：把"确认过的值"强制灌回两个 ref，用户看到的必须是真的存下去的那份。
    // 这一步同时把基线推到新值，之后 device 再刷新不会把输入框判成"编辑中"。
    syncFromDevice(true);
    await chat.refreshFriends();
    app.toast(t("settings.profile.toast.saved"), "success");
  });
}

/** 昵称：失焦或回车即保存（即点即存，无「保存」按钮）。 */
async function saveProfileNow() {
  const parsed = nicknameSchema.safeParse(nickname.value);
  if (!parsed.success) {
    const issue = parsed.error.issues[0];
    app.toast(
      t(issue ? issue.message : "settings.profile.toast.nicknameEmpty", { max: MAX_NICKNAME_CHARS }),
      "error",
    );
    nickname.value = app.device?.nickname ?? "";
    // 回滚也要把基线一起对齐，否则这份"已还原"的草稿会被一直判成 dirty
    // （下一次 device 刷新就再也跟不上了）。头像不动：那是另一格的未保存改动。
    nicknameBaseline.value = nickname.value;
    return;
  }
  await persistProfile(parsed.data);
}

const ime = useImeEnterGuard();
function onNicknameKeydown(e: KeyboardEvent) {
  // 输入法的回车是把候选落字，不是"这个名字改完了"。判据不能只看 `e.key === "Enter"`：
  // macOS WKWebView 上 compositionend 先于 keydown，那一刻 isComposing 已经是 false
  // （同一条坑的来龙去脉见 `composables/useImeEnterGuard`）。
  if (ime.isIme(e)) return;
  e.preventDefault();
  (e.target as HTMLInputElement).blur(); // blur 触发 @blur 的保存
}

/**
 * 头像的体积/压缩口径都住在 `@/utils/avatarImage`（那里有判据）：
 * 输入按原始文件判（用户 2026-09-29：「限制大小在 10MB 以内」），产出**一律** JPEG 并压到 1MB 以内。
 */
async function onAvatarChange(e: Event) {
  const input = e.target as HTMLInputElement;
  const f = input.files?.[0];
  input.value = ""; // 清空，允许重复选择同一文件
  if (!f) return;
  if (!f.type.startsWith("image/")) {
    app.toast(t("settings.profile.toast.notImage"), "error");
    return;
  }
  if (f.size > AVATAR_INPUT_MAX_BYTES) {
    app.toast(t("settings.profile.toast.avatarTooLarge", { mb: AVATAR_INPUT_LIMIT_MB }), "error");
    return;
  }
  try {
    const next = await processAvatar(f);
    const prev = avatar.value;
    avatar.value = next; // 乐观：先让用户看见换成了这张
    try {
      // ⚠️ **不复用 `saveProfileNow()`**（用户 #24 的根因）：那条对"昵称为空"是提前 return，
      // 于是"输入框恰好被清空 + 点头像"会让这次上传**被静默丢掉** —— 页面显示新头像、
      // 后端里还是旧的，切个页就弹回去，正是"显示成功但没真成功"。
      // 昵称为空是**另一个字段的未保存编辑**，头像该以库里现有的昵称为准一起提交。
      const name = nickname.value.trim() || app.device?.nickname || "";
      if (!name) {
        // 连库里都没有昵称（设备信息还没到位）⇒ 明确拒绝，不发一个空昵称出去
        avatar.value = prev;
        app.toast(t("settings.profile.toast.nicknameEmpty"), "error");
        return;
      }
      await persistProfile(name);
    } catch (e) {
      // 保存失败必须**回滚**：不回滚的话页面上挂着的是一个从没落库的头像
      avatar.value = prev;
      app.toastError(e, t("settings.profile.toast.avatarFail"));
    }
  } catch {
    // 图片本身读不出来（解码/画布失败）：这时还没动过 avatar，不需要回滚
    app.toast(t("settings.profile.toast.avatarFail"), "error");
  }
}

/**
 * 默认头像：把选中的 emoji × 背景色渲染成一张 SVG data URL，复用上传头像同一条
 * `persistProfile`（广播、落库、回滚都不另起一条路）。
 *
 * 乐观预览与图片上传同一口径：先让用户看到换成了这张，落库失败再回滚 ——
 * 否则页面上会挂着一张从没同步出去的脸。
 */
async function onPresetApply(seed: AvatarSeed) {
  if (savingProfile.value) return;
  const name = nickname.value.trim() || app.device?.nickname || "";
  if (!name) {
    app.toast(t("settings.profile.toast.nicknameEmpty"), "error");
    return;
  }
  const prev = avatar.value;
  avatar.value = avatarPresetDataUrl(seed);
  presetOpen.value = false;
  try {
    await persistProfile(name);
  } catch (e) {
    avatar.value = prev;
    app.toastError(e, t("settings.profile.toast.avatarFail"));
  }
}

/**
 * 中心裁剪为正方形 → 缩放到 AVATAR_SIZE（不放大）→ **JPEG** data URL。
 * 裁剪规则：上下长取宽度、左右长取高度，即以较短边为基准、居中裁成正方形。
 *
 * 为什么从 PNG 换成 JPEG（用户 2026-09-29）：PNG 对照片几乎不压缩，一张 512px 的照片 PNG
 * 能到 300KB+，而头像要跨端广播；JPEG 在同样观感下小一个量级，还顺带把 HEIC 这类
 * 对端画不出来的格式转成了公共分母。质量按阶梯**从高往低**取第一个够小的档位（见该模块）。
 */
function processAvatar(file: File): Promise<string> {
  return new Promise((resolve, reject) => {
    const url = URL.createObjectURL(file);
    const img = new Image();
    img.onload = () => {
      try {
        const side = Math.min(img.naturalWidth, img.naturalHeight);
        const sx = (img.naturalWidth - side) / 2;
        const sy = (img.naturalHeight - side) / 2;
        const out = Math.min(side, AVATAR_SIZE);
        const canvas = document.createElement("canvas");
        canvas.width = out;
        canvas.height = out;
        const ctx = canvas.getContext("2d");
        if (!ctx) throw new Error("no 2d context");
        // JPEG 没有透明通道：先铺白底，否则带 alpha 的图（logo 那类）整块变黑
        ctx.fillStyle = "#fff";
        ctx.fillRect(0, 0, out, out);
        // 缩到 512 是这条链上唯一会真正"糊"的一步：默认的重采样在大比例缩小下会丢细节，
        // `high` 让浏览器走它最好的过滤（用户 2026-09-29 抱怨的"不清晰"里，头像那一半在这儿）
        ctx.imageSmoothingEnabled = true;
        ctx.imageSmoothingQuality = "high";
        ctx.drawImage(img, sx, sy, side, side, 0, 0, out, out);
        URL.revokeObjectURL(url);
        resolve(pickAvatarJpeg((q) => canvas.toDataURL("image/jpeg", q)));
      } catch (err) {
        URL.revokeObjectURL(url);
        reject(err);
      }
    };
    img.onerror = () => {
      URL.revokeObjectURL(url);
      reject(new Error("image load failed"));
    };
    img.src = url;
  });
}
</script>

<template>
  <SettingsGroup :title="t('settings.group.profile')">
    <!-- 头像与右侧字段**视觉同高**（用户 2026-10-22：「头像缩一下，上下左右要对齐」）：
         头像 64px；右侧 = 输入行 34 + 间距 4 + 按钮行 30 = 68px，居中后上下各差 2px，
         肉眼看是一条水平带。头像再大（80）就会比按钮行高出一截。 -->
    <div class="settings-card-row flex items-center gap-4">
      <!-- 头像本体交给 SelfAvatar：与导航栏、"我的"页同一数据源、同一张默认脸。
           换头像的入口从"整块红色蒙版"改成右下角标，两个理由：
           ① 蒙版写的是 `opacity-0 group-hover:opacity-100`，而 `@media (hover: none)` 会把
              触屏悬停兜底那个类强制成常显（见 style.css）⇒ 手机上头像被整个盖掉，
              用户看到的就是一张红卡片（2026-10-07 反馈）；
           ② `--gosslan-danger` 是危险色，"换一张图"不是破坏性动作。
           角标做成**兄弟节点**而不是塞进 SelfAvatar：那层根节点带 overflow-hidden，
           负偏移会被裁掉。`preview-src` 传的是本地那份乐观预览（失败会回滚）。 -->
      <button
        data-profile-avatar
        class="relative shrink-0"
        :title="t('settings.profile.changeAvatar')"
        :aria-label="t('settings.profile.changeAvatar')"
        @click="avatarInput?.click()"
      >
        <SelfAvatar :preview-src="avatar" class="h-16 w-16 rounded-[var(--gosslan-avatar-radius)]" />
        <span
          class="pointer-events-none absolute -bottom-1 -right-1 flex h-6 w-6 items-center justify-center rounded-full border-2 border-[var(--gosslan-panel)] bg-[var(--gosslan-primary-active)] text-[var(--gosslan-on-primary)]"
        >
          <Icon name="camera" class="h-3.5 w-3.5" :stroke-width="2" />
        </span>
      </button>

      <div data-profile-fields class="min-w-0 flex-1">
        <!-- 焦点提示**透明**（与应用其它字段同一套：`focus:border-transparent`）。
             `border border-transparent` 是常驻的 1px 边框（静止时透明）——不能等聚焦时才加边框，
             否则聚焦那一下字段尺寸会变、里面的文字跟着跳。
             用户 2026-09-16 明确不要聚焦色，原本的 `focus:ring-2 focus:ring-primary` 实心方框、
             以及全局焦点环那条外圈方框都已去掉。
             计数与输入同排：给读数留固定宽，第一个字打进去时输入框不会横向跳。 -->
        <!-- 计数与输入同排：给读数留固定宽，第一个字打进去时输入框不会横向跳。
             用户 2026-10-23（移动端）：这一行要更松——去掉「我在线」那三个字只留绿点，
             并把输入框与计数之间的空隙收紧（桌面上这三样不变：`:class` 只在 isMobile 时生效）。 -->
        <div class="flex items-center" :class="app.isMobile ? 'gap-1' : 'gap-2'">
          <input
            v-model="nickname"
            :maxlength="MAX_NICKNAME_CHARS"
            :aria-busy="savingProfile"
            class="h-9 min-w-0 flex-1 rounded-[var(--gosslan-radius-md)] border border-[var(--gosslan-field-border)] bg-[var(--gosslan-field)] px-3 py-1 text-body outline-none transition focus:border-[var(--gosslan-primary)]"
            :placeholder="t('settings.profile.nickname.placeholder')"
            @blur="saveProfileNow"
            @keydown.enter="onNicknameKeydown"
            @compositionstart="ime.onStart"
            @compositionend="ime.onEnd"
          />
          <span class="shrink-0 text-right" :class="app.isMobile ? 'w-9' : 'w-12'">
            <CharCounter :text="nickname" :max="MAX_NICKNAME_CHARS" />
          </span>
          <!-- 在线状态与昵称同一行：窄屏时输入框收缩，不让它被 ml-auto 推到孤行。
               移动端只留状态点（用户 2026-10-23：「我在线」三个字去掉）。 -->
          <span class="flex shrink-0 items-center gap-1.5 text-meta text-[var(--gosslan-text-2)]">
            <span class="h-2 w-2 rounded-full" :class="app.present ? 'bg-[var(--gosslan-success)]' : 'bg-[var(--gosslan-status-offline)]'"></span>
            <span v-if="!app.isMobile">{{ app.present ? t("settings.profile.online") : t("settings.profile.offline") }}</span>
          </span>
        </div>
        <div class="mt-1 flex flex-wrap items-center gap-2">
          <button
            class="tap-safe rounded-[var(--gosslan-radius-md)] border border-[var(--gosslan-border)] px-3 py-1.5 text-meta transition hover:bg-[var(--gosslan-hover)]"
            @click="avatarInput?.click()"
          >
            {{ t("settings.profile.changeAvatar") }}
          </button>
          <button
            data-default-avatar-entry
            class="tap-safe rounded-[var(--gosslan-radius-md)] border border-[var(--gosslan-border)] px-3 py-1.5 text-meta transition hover:bg-[var(--gosslan-hover)]"
            @click="presetOpen = true"
          >
            {{ t("settings.profile.defaultAvatar") }}
          </button>
        </div>
      </div>
    </div>
    <input ref="avatarInput" type="file" accept="image/*" class="hidden" @change="onAvatarChange" />
    <AvatarPresetDialog
      :open="presetOpen"
      :initial="presetInitial"
      :saving="savingProfile"
      @close="presetOpen = false"
      @apply="onPresetApply"
    />
  </SettingsGroup>
</template>
