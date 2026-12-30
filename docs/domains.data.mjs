/**
 * Gosslan 领域图（machine-readable）。
 *
 * ## ⚠️ 为什么是 `.mjs` 而不是 `domains.yml`
 *
 * 原计划写 YAML，实测**工具链里没有 YAML 解析器**：Node 没有（`node_modules` 里无
 * `yaml`/`js-yaml`）、Python 没有（无 `pyyaml`），只有 Ruby 有 —— 为一个守门脚本引入
 * Ruby 依赖不合适，而**在守门脚本里手写 YAML 子集解析器更糟**：解析错了会让守门静默失效，
 * 那比没有守门更危险。
 *
 * `.mjs` 的额外好处：零解析（直接 `import`）、支持注释（就是本文件）、
 * 后续 Phase 6 的 Change Budget 也能 import 它拿 `tier`。
 *
 * ## 这份文件是干什么的
 *
 * 它把「领域 → 路径 → 层级 → 不变量 → **活路径在哪个家**」写成机器可读的形式，供：
 *
 *   ① `scripts/check-domain-map.mjs` 守门（路径必须存在、一文件不许属两域、不许有文件没归属）；
 *   ② Phase 6 的 Change Budget / 修改半径检查（读 `tier`）；
 *   ③ 人（与 AI）在动手前回答「我改的是哪个领域、它的边界在哪」。
 *
 * ## ⚠️ 为什么必须有 `active_home`（本文件最重要的字段）
 *
 * 本仓库处在一次**半完成的 ADR 迁移**中：同一个关注点常常有**两个家**
 * （老的还在跑数据、新的部分接线）。此时"域 = 某个目录"是**错的地图** ——
 * AI 会照着它去改新家，而真跑数据的是老家，于是「改完这个 bug 又冒那个」。
 *
 * 所以每个领域强制回答：**这个关注点有几个家？哪个在跑数据？**
 * 逐条证据（file:line）在 `docs/migration-ledger.md`。
 *
 * 历史教训：Phase 2 我按「用例上方的 #[cfg]」推导 Windows 测试基线、漏掉**模块级** cfg，
 * 被 CI 当场打回；Phase 3/4 又先后发现 macOS、Android 两侧各有一份"载荷预算"的独立实现。
 * **地图错了比没有地图更危险** —— 它会被当成事实执行。
 *
 * ## `consumes` 字段（为什么它跟 `enforce` 一样重要）
 *
 * 每个领域有一个可选的 `consumes: [domainId]` 列表，**声明本领域合法依赖的
 * 其他领域**。`scripts/check-domain-deps.mjs` 会扫描域内每个 `.rs` 文件的
 * `use crate::xxx`（**排除 `#[cfg(test)] mod tests` 内**），对每条引用解析
 * 它的归属：
 *
 *   · 落到别的领域 → 那个领域必须在 `consumes` 里，否则 FAIL；
 *   · 落到装配层（`commands` / `state` / `network` / `lib` / `main`）→ 放行；
 *   · 落到一个既没在任何领域 paths、也不是装配的模块 → 放行（unmapped）。
 *
 * 这一层的关键判断要诚实 —— `consumes` 太严，CI 第一天全红；`consumes`
 * 太松，啥也拦不住。当前值基于实测 `use crate::xxx` 清单（**生产代码**，
 * 不是测试），逐条对应 `docs/migration-ledger.md` 的事实。
 *
 * **不写 `consumes` 也能跑守门**（守门只在引用落到已声明的别的领域时 FAIL），
 * 但 `consumes: []` 跟"我没想清楚"是两件事 —— 至少写个空数组，强迫自己
 * 决定。
 *
 * ## `enforce` 为什么全是 false（别急着打开）
 *
 * `enforce: true` 表示"该领域边界已是事实、可由机器守住"（例如禁止跨领域直接引用）。
 * 现在**一个都不能开**：多数领域边界还在迁移中，开了第一天就全红，而红门禁会催生绕过。
 * 规则：**边界收口完成一个，打开一个**（Phase 6）。
 *
 * ⚠️ **`enforce` 当前只守"开关"**（F 判据：`enforce:true` 与 `secondHome` 互斥），
 * 不守"跨领域是否合法" —— 那层守门就是 `check-domain-deps.mjs`，
 * 由每个领域自己写 `consumes` 决定，所以**两个守门各司其职**：
 * `check-domain-map.mjs` 守图的形式，`check-domain-deps.mjs` 守图的依赖方向。
 */

export default {
  version: 1,

  /**
   * 覆盖检查的根：`check-domain-map.mjs` 会要求这些根下的**每个文件**都被某个领域认领，
   * 或显式列进 `unmapped`。
   */
  coverageRoots: ["src-tauri/src", "src"],

  /**
   * 不属于任何业务领域的**文件级**清单（显式列出，而不是"没提到就算漏"）。
   * 加新条目前请先想清楚：它真不属于任何领域吗？
   */
  unmapped: [
    ["src/test/setup.ts", "T2：Vitest 环境桩（happy-dom 下的 Tauri IPC 最小桩），仅测试车道使用，不属业务领域"],
    ["src/types/mjs-modules.d.ts", "T1：scripts/*.mjs 工具脚本的 ambient 模块声明（测试类型检查用），不属业务领域"],
    ["src-tauri/src/private_fs.rs", "跨领域文件权限原语（persistence 的 DB/侧车/备份 + observability 的日志/崩溃现场共用）；不归任一业务域，避免 platform↔persistence 反向依赖"],
    ["src-tauri/src/main.rs", "6 行，只有 tauri::Builder 的入口调用"],
    ["src-tauri/src/lib.rs", "560 行：模块注册 + 窗口管理 + 命令注册表（跨领域组装点，Phase 7）。2026-09-28 起测试整段搬进同目录的 lib_tests.rs ⇒ 本文件只剩生产码"],
    ["src-tauri/src/startup_error.rs", "启动失败那一扇独立错误窗（审计 A2）：读 db/state 的失败文案、自己起 `AppState::init` 重试、再调 lib.rs 的 `finish_boot` ⇒ 同时跨 persistence / observability / platform，归任一业务域都会造出反向依赖（与 lib.rs 同一条口径）"],
    ["src-tauri/src/watchdog.rs", "卡死看门狗：同时读 state 的活动操作、tray 的 tooltip、notifications 的通知出口与 logging 的现场文件 ⇒ 跨领域组装点，归任一业务域都会造出反向依赖"],
    ["src-tauri/src/pending_ui.rs", "关窗回收主窗口（WebView2 进程树）期间暂存的 UI 意图队列：被 tray.rs / notifications.rs / menu.rs / commands/window.rs 共同写入、由命令层读取 ⇒ 跨领域组装点，归任一业务域都会造出反向依赖"],
    ["src-tauri/src/worker_supervisor.rs", "常驻 worker 看门狗（审计 R-05）：名单里同时装着 state.rs 的四个上报器与 network::transport 的 outbox 清扫器 ⇒ 归任一业务域都会造出反向依赖（persistence/transport → 本文件）。与 lib.rs 同一条口径：跨领域组装点不归业务域"],
    ["src-tauri/src/lib_tests.rs", "分册（include! 回 lib.rs 同一模块）：源码守卫的三份「视图」+ 11 行 include! 壳，2026-10-06 从 4,009 行切出来"],
    // ↓ 同一刀的另外 11 册：**必须与 lib_tests.rs 同级平铺**，因为册内 `include_str!("commands.rs")` /
    //   `include_str!("../gen/android/…")` 是相对本文件的路径，换目录会整体偏移一位（编译器会拒，
    //   但那就不是"逐字未变"的搬家，恒等判据降级）。它们都是"守门人的守门人"，跨业务领域 ⇒ 归 unmapped。
    ["src-tauri/src/lib_source_view_tests.rs", "测试分册：三份守卫视图的登记对账 + 按形状取源码的解析器"],
    ["src-tauri/src/lib_window_tests.rs", "测试分册：capability 窗口标签、辅助窗口单例/串行、Cmd-W、外链协议门"],
    ["src-tauri/src/lib_android_jni_tests.rs", "测试分册：Rust extern 与 Kotlin 签名互点、release 的 proguard keep 名单"],
    ["src-tauri/src/lib_ble_tests.rs", "测试分册：BLE 指定拨号器、握手跳帧、外设节奏、载荷预算单一来源"],
    ["src-tauri/src/lib_file_tests.rs", "测试分册：文件传输形状（泡前不整档扫、进度按已写字节、取消按收件人）"],
    ["src-tauri/src/lib_relay_data_tests.rs", "测试分册：中继数据面策略、回收终态在锁外、口令不进日志、电路标 Relay"],
    ["src-tauri/src/lib_outbox_tests.rs", "测试分册：Outbox 与过期终态（先落库再 emit、破坏性写延后）"],
    ["src-tauri/src/lib_friend_identity_tests.rs", "测试分册：好友申请/自动接受与「三条路径各绑一次公钥」"],
    ["src-tauri/src/lib_compat_gating_tests.rs", "测试分册：跨版本声明、新帧类型在发送口门控、受众三态"],
    ["src-tauri/src/lib_startup_config_tests.rs", "测试分册：降级拒绝早于写、锁内不 await、符号链、通道偏好持久化"],
    ["src-tauri/src/lib_delivery_shape_tests.rs", "测试分册：未知帧容忍、离线仍列出、群密钥先于群消息等接线形状"],
    ["src-tauri/src/lib_error_code_tests.rs", "测试分册：B6 错误码的「触发点 → 码」绑定与 `coded()` 形状（守门人的守门人）"],
    [
      "src-tauri/src/commands.rs",
      "include! 物理拆分的命令装配层：前后端边界，按领域拆是 Phase 7 的事",
    ],
    [
      "src-tauri/src/commands",
      "commands.rs 的 include! 子模块（逻辑仍属装配层）：",
    ],
    ["src-tauri/src/state.rs", "跨领域共享状态（耦合热点）"],
    ["src-tauri/src/mem_shed.rs", "低内存分级减负 / 救命预留 / 三档崩前自重启：读 mem_diag 的提交余量、写 logging 现场、发 notifications 与 UI 事件、调 restart，并被 state / network / watchdog 共同读取 ⇒ 跨领域组装点（与 watchdog.rs 同一条口径）"],
    ["src-tauri/src/focus_rhythm.rs", "前台/失焦节奏的纯状态机（2026-11-04 引入）：`commands/network.rs` 的窗口信号与 `state.rs` 的蓝牙扫描节奏共用 ⇒ 归任一业务域都会造出反向依赖（与 watchdog.rs 同一条口径）"],
    // ↓ 运行档位（2026-11-26，用户「插电/电池/锁屏三级省电」）：同样是跨领域组装点。
    //   `runtime_profile.rs` 被 network/transport（心跳/对账/打洞/广播）、network/ble、
    //   commands/network 同时读；`power/` 又是纯平台探针。归任一业务域都会造出反向依赖。
    ["src-tauri/src/runtime_profile.rs", "运行档位（三级节奏）+ 统一节拍器 + 抖动的三态防抖：被 transport / outbox_sweep / relay / discovery / ble 五处共同读取 ⇒ 跨领域共用件，与 focus_rhythm.rs 同一条口径"],
    ["src-tauri/src/power/mod.rs", "电源/锁屏探针的调度与判定语义（含 Windows 纯函数）：探针是平台能力，读写方却是上面那张档位表所在的跨领域件 ⇒ 不归业务域"],
    ["src-tauri/src/power/macos.rs", "macOS 平台探针（IOKit 供电来源 + CGSession 锁屏），纯 FFI"],
    ["src-tauri/src/power/windows.rs", "Windows 平台探针（GetSystemPowerStatus + WTS 会话标志），纯 FFI"],
    ["src-tauri/src/power/other.rs", "未接入平台（Linux 等）的安全默认：一律插电+未锁屏 ⇒ 档位恒 Active，行为与改造前一致"],
    ["src/vite-env.d.ts", "类型声明"],
    ["src/types.ts", "跨领域共享类型"],
    ["src/style.css", "全局样式（令牌化设计体系的落点）"],
    ["src/i18n", "文案（横切）"],
    ["src/data", "内置静态数据（emoji / 快捷键等）"],
    ["src/boot", "启动骨架（窗口 / 主题，横切）"],
    ["src/entries", "各窗口的入口桩（3 文件 64 行）"],
    ["src/layouts", "布局外壳"],
    ["src/assets", "静态资源（图片 / 字体）"],
    [
      "src-tauri/src/network/mod.rs",
      "老栈的组装点：起 TCP 监听 + UDP 发现（跨 transport / presence 两个领域，与 lib.rs 同类）",
    ],
  ],

  domains: [
    // -------------------------------------------------------------------------
    //  1. 身份 —— 我是谁
    // -------------------------------------------------------------------------
    {
      id: "identity",
      name: "身份",
      tier: "L3", // 密钥/身份一错就是安全问题
      paths: ["src-tauri/src/device.rs", "src-tauri/src/crypto.rs", "src-tauri/src/nickname.rs"],
      invariants: ["INV-P11", "INV-P12", "INV-P18", "INV-007", "INV-P22"],
      activeHome: "src-tauri/src/crypto.rs", // 单家，无迁移
      enforce: false,
      consumes: [], // 叶子域：crypto.rs/device.rs/nickname.rs 不 use crate::xxx（外部仅用 Identity）
      notes:
        "「我是谁」不负责「我怎么找到别人」。E2EE 密钥派生与 Hello 验签都在这。私钥永不过 UI 边界（INV-P18）。",
    },

    // -------------------------------------------------------------------------
    //  1b. 外部应用设备认证 —— 本安装作为外部应用的可信设备确认器（Phase 2）
    // -------------------------------------------------------------------------
    {
      id: "device-auth",
      name: "外部应用设备认证",
      tier: "L3", // 设备密钥/授权一错就是安全问题
      // 外部分享入口（`share.rs`：深链内容 → 待审分享队列）也归这一域：它与设备认证是同一类
      // 「外部调用方递东西进本机」的入口，且共用同一条红线（不得变成网页可静默调用本机的桥）。
      // 两者的信任模型不同（分享没有 RP 断言、不联网、必须由用户选会话并显式发送），
      // 所以实现分文件、错误码分族（DEVICE_AUTH_* / EXTERNAL_SHARE_*），只是领域归属相同。
      // （2026-11-24：独立的第三方密钥导出/导入已移除——整库备份已含绑定私钥，
      //  恢复后第三方以原账号登录；本域只剩整库备份这一族。）
      // 它们直接持/搬 RP 私钥（导出包就是私钥的容器），属同一条红线。
      // `incoming_share.rs`（系统分享目标的落地区协议：文件格式 + 校验）也归这里：
      // 它是「外部调用方递东西进本机」的又一条入口，与 `share.rs` 同一条红线。
      // `rp_key_store.rs`（RP 绑定私钥的**平台密钥库**：Windows DPAPI / Android Keystore）
      // 也归这里：它直接持/搬 RP 私钥（信封就是私钥的容器）。
      // `commands/bots.rs`（通知机器人的注册/取件/投递命令层）也归这里：通知机器人是
      // **第三类**「外部调用方递东西进本机」的入口（设备认证=外部登录、分享=外部内容、
      // 机器人=外部通知），与前两者同一条红线（外部来的东西必须经用户可见的路径，
      // 且不许伪造身份）。
      // ⚠️ `db/bots.rs`（机器人清单 + 收件箱的本地存储）**不**在这里：它落在 `db/`
      //    目录下，而 `src-tauri/src/db` 已由 persistence 域整目录认领 ⇒ 同一个文件
      //    不能被两个域认领（判据 B/C）。
      paths: ["src-tauri/src/device_auth.rs", "src-tauri/src/device_auth", "src-tauri/src/share.rs",
        // J1-4b（2026-11-21）：用户数据全量备份——加密外壳（user_backup.rs）与命令层
        // （VACUUM INTO + 信封明文化 + pending 替换）。备份里
        // 直接持/搬 RP 私钥（导出时解信封）与身份私钥（整库快照天然含 settings 两行）。
        "src-tauri/src/user_backup.rs", "src-tauri/src/backup_scope.rs", "src-tauri/src/commands/user_backup.rs",
        "src-tauri/src/incoming_share.rs", "src-tauri/src/rp_key_store.rs", "src-tauri/src/rp_key_store",
        "src-tauri/src/commands/bots.rs"],
      invariants: [],
      activeHome: "src-tauri/src/device_auth.rs", // 单家：协议核心；命令在装配层、绑定表在 persistence、UI 在 presentation
      enforce: false,
      consumes: ["observability", "identity", "persistence", "platform", "files", "messaging"], // observability: error_codes；identity: RP 私钥能力封装（crypto::RpKey）；persistence: 导出/恢复要读写 rp_device_bindings；platform: 2026-11-15 平台密钥库的 Android 后端走 JNI 桥（jni_method::kotlin_method，platform 域）；files: backup_scope.rs 在派生的部分备份库里建内容台账 schema；messaging: 2026-12-03 机器人代发群消息要带「这条是机器人发的」标记（`protocol::BotMark` / `bot_marker`）—— 标记随消息过线，主人与群友看到的一样；机器人命令层要往群里发消息，就必然依赖消息协议
      notes:
        "外部分享入口（2026-11-14）：`gosslan://share?…` 内联内容 → 内存排队 → 面板选会话后由用户显式发送；不联网、不落库、不发消息。外部应用（RP）把本安装绑定为可信设备：RP 专属 Ed25519 密钥（**不复用 P2P 身份钥**，避免跨站关联）+ pairwise subject + 强制确认 UI。与核心 P2P 身份隔离，不触好友/传输/身份锚点。Phase 2 客户端最小绑定；RP 后端在外部，契约 mock 驱动。私钥不过 UI 边界（INV-P18 延伸）。真机深链唤起与系统协议注册 NOT RUN。",
    },

    // -------------------------------------------------------------------------
    //  2. 在线状态与发现 —— 谁能被看见
    // -------------------------------------------------------------------------
    {
      id: "presence",
      name: "在线状态与发现",
      tier: "L3",
      paths: [
        "src-tauri/src/network/discovery.rs", // 发现数据面（活）
        "src-tauri/src/discovery", // Routed 配置解析（活）
      ],
      invariants: ["INV-P21"],
      activeHome: "src-tauri/src/network/discovery.rs",
      secondHome: "src-tauri/src/discovery",
      secondHomeStatus: "配置解析（活）",
      enforce: false,
      consumes: ["routing", "messaging", "transport", "observability", "persistence", "identity"], // 实测:discovery/* 用 mesh(→routing) + protocol(→messaging)；旧家 network/discovery.rs 还用 network::transport(→transport)；random_key 来自 identity
      // ↑ 第 4 项是 5.15.26（DUP-03 墙上时钟收一家）加的：`sweep_peers` 要的"现在几点"改从
      // `logging::now_ms` 这一个家取。当时棘轮当场报「内联跨域引用对数 7 超过上限 6」——
      // 它盯的是**判据看不见的写法**（内联 `crate::logging::…` 且本域没有任何对应的 use），
      // 修法是按判据自己给的两条里选①：改成顶层 `use` 并写进 consumes，让这条依赖回到看得见的地方。
      // ↑ 第 5 项是 5.17.6（按需跨网段探测）加的：`broadcast_probe` 要读用户配置的 routed
      // 端点（`db::get_setting_checked`）。原来那条内联写法当场让内联对数 6→7 判红，
      // 同样按①收口：改成顶层 `use crate::db::get_setting_checked` 并登记在这里。
      // ⚠️ 上限调大是被明令禁止的（"那等于把洞又变成沉默的"）。
      // ⚠️ 本字段在 docs/ARCHITECTURE-MAP.html 有一份手抄快照，`check-domain-map.mjs` **不对账它**
      //（2026-10-29 现读：那个脚本里没有 cons/consumes 字样）⇒ 改这里必须同改那一行，没有东西会替你红。
      notes:
        "用户可见症状（2026-09-14）：「局域网直连上了，好友在线状态却不实时」——已有非空转护栏（「在线状态必须包含有活跃链路的节点」）。迁移详见 docs/migration-ledger.md 的「局域网发现」条。",
    },

    // -------------------------------------------------------------------------
    //  3. 好友关系
    // -------------------------------------------------------------------------
    {
      id: "friendship",
      name: "好友关系",
      tier: "L3",
      // 目前住在 commands.rs + db.rs 里，**没有独立文件** —— 这正是它最容易跨界污染的原因
      paths: [],
      invariants: [
        "INV-P12",
        // ↓ 2026-10-14 补登。**本域 paths 是空的**（关系流程今天没有独立文件），所以这条登记的依据
        // 不是"文件在本域"，而是"这条契约管的就是好友关系这一格"，实现体跨三域、逐处点名在此：
        // 幂等家与两个到达点 = transport（network/transport/handshake.rs:364 / :292，
        // handle_identity.rs:188 / :210，gossip.rs:501 / :523）；通知出口 = platform（notifications.rs）；
        // 同意那一支的幂等键 = persistence 的 friends 表（db/friends.rs 的 get_friend）。
        "INV-P33",
        // ↓ 2026-11-03 补登：撤回好友申请同样是**好友关系这一格**的契约，实现跨三处 ——
        // 命令入口 commands/mobile_picker.rs（cancel/accept 的仲裁与界面来源）、
        // 状态家 db/friends.rs 的三份键族与墓碑、补发/入站处理 network/transport/handshake.rs + gossip.rs。
        "INV-P37",
      ],
      activeHome: null,
      activeHomeNote: "暂无独立文件：逻辑在 commands.rs 的 friend 命令与 db/friends.rs 的表 CRUD",
      enforce: false,
      consumes: [], // 暂无独立代码；待 Phase 7 提取后再补
      notes:
        "⚠️ **Friend ≠ Peer**：`Peer` 是「发现到了」，`Friend` 是「关系已建立」。混同是 Presence 类 bug 的常见来源。",
    },

    // -------------------------------------------------------------------------
    //  4. 消息（Gosslan 最核心）
    // -------------------------------------------------------------------------
    {
      id: "messaging",
      name: "消息",
      tier: "L3",
      paths: ["src-tauri/src/protocol.rs", "src-tauri/src/e2ee_v2.rs", "src-tauri/src/protocol_tests.rs", "src-tauri/src/gossip_engine.rs"],
      invariants: [
        "INV-001",
        "INV-002",
        // ↓ 2026-11-02 补登（判据 G 第一次跑就把这 6 条无主的点出来；口径同「本节/其判据点名的实现落在本域 paths 上」）：
        "INV-P13", // 协议演进必须显式：帧的未知 kind 容忍在 protocol.rs，`tests::unknown_wire_frame_is_tolerated_after_auth` 是本条点名的钩子之一
        "INV-003",
        "INV-004",
        "INV-005",
        "INV-006",
        "INV-P01",
        "INV-P02",
        "INV-P03",
        "INV-P04",
        "INV-P07",
        "INV-P08",
        "INV-P19",
        "INV-P22",
        // 2026-10-14 补登（此前这份名单停在 P23，P24 以后的十条一条都没登记 ⇒ 图上按领域筛不变量是空的）：
        // 登记口径 = **本节正文里点名过的、且落在本域 paths 上的实现/判据**，不是"语义上像"。
        "INV-P24", // protocol.rs：PROTOCOL_VERSION / kind 容忍表（FLEX_DM_KIND、DM_LEGACY_KINDS、kind_allowed_by_features）
        "INV-P29", // protocol.rs：群任务载荷里那格固定编号（字母只是显示态、数字才是契约）
      ],
      activeHome: "src-tauri/src/protocol.rs",
      enforce: false,
      consumes: ["identity", "observability"], // identity: gossip_engine.rs 用 crypto::Identity；observability: protocol.rs 的 `recall_verdict` 要产出在册的 MSG_NOT_IN_CONV 码（B6 试点批，显式 `use` 而不是内联全限定）
      notes:
        "直发 + Gossip + 离线补发统一 msg_id 幂等去重；消息先落 outbox，ACK 到达才删。**已知例外**（protocol-invariants §22）：「和自己聊天」不进 outbox、不 gossip、不加密（INV-P03/P04 例外）。消息语义的**实际执行点**仍在 network/transport.rs（约 9600 行，正按 include! 分册中）—— 那是 Phase 7 的拆分目标。",
    },

    // -------------------------------------------------------------------------
    //  5. 路由 / Mesh
    // -------------------------------------------------------------------------
    {
      id: "routing",
      name: "路由与中继",
      tier: "L3",
      paths: [
        "src-tauri/src/mesh",
        "src-tauri/src/file_relay.rs", // 原 relay_manager.rs 重命名 —— `lib.rs:19` 那句「与 mesh::router 无关」注释随之消失,命名撞车处理了一处
      ],
      invariants: ["INV-P20"],
      activeHome: "src-tauri/src/mesh",
      enforce: false,
      consumes: ["messaging", "observability"], // messaging: mesh/router.rs 用 gossip_engine::{BloomFilter, LruSet}（测试内引用 transport 的 HEARTBEAT_INTERVAL_SECS 已被 check-domain-deps.mjs 排除）；observability: 5.15.40 起 file_relay.rs 的拒收要发在册的码（`logging::FAIL_CODE_*`）并按 `classify_write_failure` 分诊盘满
      notes:
        "`mesh/` 是**本仓库最成型的领域模块**（candidate / connection / endpoint / manager / path / peer / relay_policy / router / selection 各自独立文件，有 ADR-0013/0014 背书）。⚠️ relay_manager.rs 属于**文件切片中继**（BitTorrent 式分发），不是路由 —— 命名撞车，lib.rs:19 那句注释就是为它写的。",
    },

    // -------------------------------------------------------------------------
    //  6. 传输 —— 怎么送字节   ⚠️ 三家 + 命名撞车
    // -------------------------------------------------------------------------
    {
      id: "transport",
      name: "传输",
      tier: "L3",
      paths: [
        "src-tauri/src/network/ble.rs", // BLE 中央角色（活）
        // 分册目录：`network/ble/{central,peripheral,frame_io,io_loops}.rs`（2026-10-07 按角色切，
        // `include!` 回同一模块 ⇒ 同域）。与 file 那册同一条理由：按目录认领，视图登记才逐册。
        "src-tauri/src/network/ble",
        "src-tauri/src/network/transport.rs", // TCP 数据面（活，主文件；正按 include! 分册中）
        "src-tauri/src/network/transport/tests.rs", // 分册：行为测试的模块壳（只剩 use + 15 行 include!，2026-10-06 再切）
        "src-tauri/src/network/transport/outbound.rs", // 分册：出站投递 + 链路选路（同模块，非新领域）
        "src-tauri/src/network/transport/gossip.rs", // 分册：Gossip 消费判据与 handle_gossip（同模块）
        "src-tauri/src/network/transport/relay.rs", // 分册：公网盲管道中继的会合循环与协商接线（ADR-0020，同模块）
        "src-tauri/src/network/transport/pending_keys.rs", // 分册：待发群密钥登记表（同模块，2026-10-06 搬出）
        "src-tauri/src/network/transport/peer_state.rs", // 分册：会话链路快照 + peers 在线状态 + 成员公钥（同模块）
        "src-tauri/src/network/transport/member_notices.rs", // 分册：成员变动的群内系统消息与文案（同模块）
        "src-tauri/src/network/transport/outbox_flush.rs", // 分册：单聊/群聊离线队列补发（同模块）
        "src-tauri/src/network/transport/session_v2.rs",
        "src-tauri/src/network/transport/queue_policy.rs", // 分册：链路队列字节预算与槽数折算（同模块，2026-10-06 第二批搬出）
        "src-tauri/src/network/transport/link_state.rs", // 分册：conv_link 快照与连接登记表（同模块，2026-10-06 第二批搬出）
        "src-tauri/src/network/transport/relay_file.rs", // 分册：中继文件传输 offer/chunk（同模块，2026-10-06 第二批搬出）
        "src-tauri/src/network/transport/outbox_sweep.rs", // 分册：Outbox 超时清扫与过期终态（同模块，2026-10-06 第二批搬出）
        "src-tauri/src/network/transport/read_receipt.rs", // 分册：已读回执路由与待发队列（同模块，2026-10-06 第二批搬出）
        "src-tauri/src/network/transport/e2ee_payload.rs", // 分册（同模块，2026-10-06 第三批搬出）
        "src-tauri/src/network/transport/group_file.rs", // 分册（同模块，2026-10-06 第三批搬出）
        "src-tauri/src/network/transport/group_membership.rs", // 分册（同模块，2026-10-06 第三批搬出）
        "src-tauri/src/network/transport/peer_registry.rs", // 分册（同模块，2026-10-06 第三批搬出）
        "src-tauri/src/network/transport/handshake.rs", // 分册（同模块，2026-10-06 第四批搬出）
        "src-tauri/src/network/transport/dial.rs", // 分册（同模块，2026-10-06 第四批搬出）
        // ↓ 2026-10-07：`handle_message` 按**消息族**做函数级拆分后各族的入口册。
        // 同模块（`transport.rs` 用 include! 贴回同一个模块 ⇒ 模块路径/可见性/测试名全不变），
        // 所以这不是新领域，只是"分发留在主文件、处理体各归一册"。
        // 漏登记会被 `check-domain-map.mjs` 判据 D 当场拦下（"无主文件"），不会静默失明。
        "src-tauri/src/network/transport/handle_file.rs", // 分册：单聊文件传输 6 个变体的处理体
        "src-tauri/src/network/transport/handle_share.rs", // 分册：共享目录拉取 + 单跳中继 6 个变体
        "src-tauri/src/network/transport/handle_group.rs", // 分册：群聊成员/密钥/群文件/群历史 13 个变体（臂数现算：`node scripts/check-test-manifest.mjs` 不判这个，取 `dispatch_tests.rs` 里那份 families 台账）
        "src-tauri/src/network/group_history.rs", // 群历史同步引擎（2026-10-16）：选源、分页拉取、应答与授权；落库那一半在 persistence 的 db/group_history.rs
        "src-tauri/src/network/transport/handle_identity.rs", // 分册：身份握手与好友关系 8 个变体
        "src-tauri/src/network/transport/handle_messaging.rs", // 分册：消息与送达回执 4 个变体
        // ↓ 2026-10-06：`tests.rs`（原 3,227 行、113 个顶层项）按内聚再切 15 册。
        // 册名一律以 `_tests.rs` 结尾 —— `lib_tests.rs` 的登记对账守卫按这个后缀把它们豁免在
        // 「生产码全集」视图之外（视图只装生产码）。这些是测试分册，不是新领域。
        "src-tauri/src/network/transport/handshake_tests.rs", // 测试分册：握手帧预算 + Hello 验签 + 公钥锚
        "src-tauri/src/network/transport/peer_state_tests.rs", // 测试分册：在线判定 + 成员公钥解析/补绑
        "src-tauri/src/network/transport/dial_tests.rs", // 测试分册：拨号判据
        "src-tauri/src/network/transport/route_tests.rs", // 测试分册：多链路选路次序
        "src-tauri/src/network/transport/outbound_tests.rs", // 测试分册：出站投递/failover/背压
        "src-tauri/src/network/transport/queue_tests.rs", // 测试分册：链路队列字节预算与创建点
        "src-tauri/src/network/transport/framing_tests.rs", // 测试分册：帧编解码与读写循环
        "src-tauri/src/network/transport/relay_tests.rs", // 测试分册：中继定向转发与中继侧 Ack
        "src-tauri/src/network/transport/gossip_tests.rs", // 测试分册：Gossip 消费判据与传播层
        "src-tauri/src/network/transport/e2ee_tests.rs", // 测试分册：直连 E2EE 载荷解封与重密封
        "src-tauri/src/network/transport/group_keys_tests.rs", // 测试分册：待发群密钥登记与重发
        "src-tauri/src/network/transport/dispatch_tests.rs", // 测试分册：入站去重/副作用/好友权限门
        "src-tauri/src/network/transport/outbox_tests.rs", // 测试分册：离线队列与过期终态
        "src-tauri/src/network/transport/read_receipt_tests.rs", // 测试分册：已读回执
        "src-tauri/src/network/transport/listen_tests.rs", // 测试分册：监听口平台语义
        "src-tauri/src/network/transport/content_pull_route_tests.rs", // 测试分册（5.18.31）：补拉回程路由（群 cid 只走群文件帧 / 非成员拒绝 / 单聊才走 1:1）
        "src-tauri/src/network/dispatch.rs", // 三优先级调度 + BLE yield + 发送状态定义（新建，2026-09）
        "src-tauri/src/transport", // 新栈（部分接线）
      ],
      invariants: [
        "INV-P20",
        "INV-P22",
        // ↓ 2026-11-02 补登（判据 G 第一次跑就把这 6 条无主的点出来；口径同「本节/其判据点名的实现落在本域 paths 上」）：
        "INV-P10", // 密文不得静默变明文：`open_direct_content` 在 network/transport/e2ee_payload.rs —— 它是 network/transport.rs 的 include! 分册
        "INV-P35", // 会话归属只来自目标：唯一定义点 network/transport/gossip.rs::inbound_conversation（本域 paths 里点名的文件）
        "INV-P23",
        // ↓ 2026-10-14 补登，口径同「本节/其判据点名的实现落在本域 paths 上」：
        "INV-P24", // 声明本机版本：network/transport/handshake.rs + network/ble.rs 两处用 PROTOCOL_VERSION
        "INV-P25", // 发射事件不得持 db 锁：本节正文引用的违规形状就在 network/transport.rs（扫描面是全仓取锁点，条数由 check-lock-scope.mjs 现算打印）
        "INV-P26", // 终态不可降级：本域有 relay_file.rs / group_file.rs / outbox_sweep.rs 等写入点（闸门实体在 persistence）
        "INV-P33", // 重复好友事件不重复通知：两个到达点 handle_identity.rs + gossip.rs，幂等家 handshake.rs
        "INV-P34", // 慢活的执行位置：本域 relay_file.rs:286/:352 是本条边界里尚未收口的两格之一（判据在 lib_file_tests.rs）
        "INV-P36", // 读库失败不许折成「没有数据」：本域有 fan-out 那几处（list_groups 折成空 ⇒ 群密钥判成"永久放弃"）、补发台账与群已读的节流留痕，以及 `chat_peer_styles` 的读-改-写整表（读失败就不写回）
        "INV-P38", // 中继文件收件回执只做可观测：新 GossipKind 按能力位门控发送，没回执不改任何状态（2026-11-03；`gossip.rs` 分册与本域 relay_file.rs 同模块）
      ],
      // ⚠️ 三个家：TCP 数据面在 network/、BLE 数据面在 network/ble.rs + transport/、控制面在 transport/mod.rs
      activeHome: "src-tauri/src/network/transport.rs", // 活路径的具体文件（network/ 整体是活的家）
      secondHome: "src-tauri/src/transport",
      secondHomeStatus: "部分接线",
      enforce: false,
      consumes: [
        "identity", // network/transport.rs 全文 use crypto
        "persistence", // network/transport.rs 全文 use db（已被台账标记为「db:: 穿透传输层」）
        "files", // network/transport.rs use network::file
        "messaging", // network/transport.rs + ble.rs + tcp.rs 用 protocol
        "routing", // network/transport.rs + ble.rs 用 mesh::*
        "presence", // network/transport.rs 用 discovery::routed
        "platform", // transport/ble_android.rs 用 jni_method::kotlin_method
        "observability", // 5.0.35 B15：transport/group_file.rs 的收尾事务耗时出口走 db_hold::note_tx（与 files 域同一条依赖）
      ],
      notes:
        "⚠️ **两个同名 transport.rs**：network/transport.rs（活；主文件 + include! 分册合计约 1 万行）与 transport/{mod,tcp}.rs（新栈）。「传输」这一个关注点今天有**三个家**：TCP 数据面走 network/、BLE 数据面走 transport/bluetooth.rs::driver + 三个外设模块、状态聚合走 transport/mod.rs（2026-09-24 0-A2 起它只剩状态汇总，**分流从来不在那里**：真分流是 dispatch.rs::message_priority + mesh/selection.rs::pick_link）。这是「改完这个 bug 又冒那个」的结构性来源，逐条证据见 docs/migration-ledger.md。BLE 载荷预算已收敛为单一事实来源（INV-P23，Phase 3/4）。",
    },

    // -------------------------------------------------------------------------
    //  7. 文件与内容
    // -------------------------------------------------------------------------
    {
      id: "files",
      name: "文件与内容",
      tier: "L3",
      paths: [
        "src-tauri/src/network/file.rs",
        "src-tauri/src/network/file_tests.rs", // 分册：尾部行为测试（include! 回同一模块，2026-09-28 搬出）
        // 分册目录：`network/file/{send,relay_push,receive,group_receive,group_resume,ledger_backfill,share_walk,group_pull}.rs`
        // （2026-10-07 按角色切册，`include!` 回同一模块 ⇒ 同域、非新领域；
        //  2026-10-16 加第六册 ledger_backfill = 群台账一次性补账，同一条 `include!` 机制）。
        // 这里**按目录认领而不是逐册点名**：`check-domain-map.mjs` 判据 D 会把该目录下任何新文件
        // 算成已归属，而"落在 file/ 里就属于文件传输域"是这条边界真正的说法；
        // 视图登记（`network/mod.rs::file_src_for_guards()`）才是逐册的，漏一册由
        // `lib_source_view_tests` 的登记对账判红 —— 两边的严格程度按各自的失效方式定。
        "src-tauri/src/network/file",
        "src-tauri/src/content", // 内容传输逻辑层
        "src-tauri/src/storage", // 二进制落盘 + 缓存清理
      ],
      invariants: [
        "INV-P17",
        "INV-P22",
        // ↓ 2026-10-14 补登，口径同「本节/其判据点名的实现落在本域 paths 上」：
        "INV-P26", // 文件传输行的终态：本域 network/file/{receive,send,relay_push}.rs 是写入点，闸门那句 WHERE 在 persistence 的 db/file_transfer.rs
        "INV-P28", // 摘表与判据同一次持锁：判据 = network/file_tests.rs 里的 group_receive_atomicity_tests 那两条（单聊侧与群侧各一条）
        "INV-P34", // 慢活只许在阻塞线程池里跑：本域有 file/receive.rs 的续传哈希、file/group_receive.rs 与 file/send.rs 的收尾/发前哈希、file/relay_push.rs:67 的发送前哈希，4.40.9 起还有 file/ledger_backfill.rs 那份补账用的整份哈希（按格判据在 ledger_backfill_tests.rs）
        "INV-P34a", // 一次系统调用级的元数据查询不是慢活：2026-10-27 的接收前卷余量预检（storage/disk_space.rs 的 statvfs / GetDiskFreeSpaceExW）留在 async 路径上；判据在 lib_source_view_tests.rs 的 inbound_space_preflight_tests
      ],
      activeHome: "src-tauri/src/network/file.rs",
      enforce: false,
      consumes: [
        "identity", // network/file.rs 用 crypto
        "persistence", // network/file.rs 用 db（与 transport 同病）
        "transport", // network/file.rs 用 network::transport
        "messaging", // network/file.rs 用 protocol::{Message, ShareEntry, FILE_CHUNK}
        "observability", // network/file.rs 用 logging::Logger（接收台账写失败的留痕）
      ],
      notes:
        "原则（storage/mod.rs）：**SQLite 不存 BLOB**，二进制全部落盘、前端异步懒加载。content/ 是「内容生命周期」逻辑层，network/file.rs 是它的网络侧执行点。",
    },

    // -------------------------------------------------------------------------
    //  8. 持久化
    // -------------------------------------------------------------------------
    {
      id: "persistence",
      name: "持久化",
      tier: "L3",
      paths: [
        "src-tauri/src/db.rs", // 438 行 / Schema + 16 include!
        "src-tauri/src/db", // 16 个子模块：settings / clocks / friends / messages / conversations / offline_queue / file_transfer / favorites(含 tests) / ...
        "src-tauri/src/export.rs", // 聊天记录导出（磁盘满 / 迁机时的自救）
      ],
      invariants: [
        "INV-P05",
        // ↓ 2026-11-02 补登（判据 G 第一次跑就把这 6 条无主的点出来；口径同「本节/其判据点名的实现落在本域 paths 上」）：
        "INV-P06", // 重试必须幂等：同 id 重投的那一步在 `db::requeue_message_for_resend`（一个事务里 INSERT OR IGNORE + 条件 UPDATE），四条钩子都是 `db::resend_requeue_tests::*`
        "INV-P09", // 传输顺序不等于应用顺序：本条的三个钩子（会话时钟单调、seq 并列按 id 破、迟到 Ack 不回退已读）全在 `db::tests::*`
        "INV-P15", // 事件是通知不是持久存储：事件丢了要能重取，取到的那份真值在库里 —— `db::tests::pending_read_survives_restart`
        "INV-P14",
        "INV-008",
        // ↓ 2026-10-14 补登，口径同「本节/其判据点名的实现落在本域 paths 上」：
        "INV-P24", // 老对端整份重建载荷时「沿用已知值」那一格：db/messages.rs 的 latest_todo_def
        "INV-P26", // 闸门实体：db/file_transfer.rs 的 upsert_transfer 尾巴那句 `WHERE status <> 'done'`（注入用例打的正是这里）
        "INV-P29", // 编号的分配与不复用：db/groups.rs 里 `mod todo_number_tests` 那四条具名判据（号从 1 起、删了不回收、避让对端分到的号）
        "INV-P36", // 严格读的家在本域：`db::get_setting_checked` 与 `db::get_group_checked` 才分得开「不存在」与「没读出来」；通道开关那格（读失败曾把用户关掉的局域网永久改成开）由 `db::tests::unreadable_channel_pref_never_overwrites_the_explicit_choice` 钉住
      ],
      activeHome: "src-tauri/src/db", // 16 个子模块（include! 物理拆分）
      enforce: false,
      consumes: [
        "messaging",
        // 2026-10-27：导出要往崩溃现场记两笔大分配（读全量行的体积 + 整篇字符串的容量）⇒ 本域确实消耗可观测性。
        // 领域方向守门只认 `use` 口径 ⇒ 这里写成 `use crate::mem_diag;`，不许退回全限定调用
        // （那会把它变成判据看不见的内联耦合，棘轮当场红 —— 本次就是被它拦下后才改的）。
        "observability",
        // 2026-11-14（#3）：db/device_auth.rs 首绑落库调 crypto::RpKey::rp_secret_b64() 导出 RP 私钥。
        // 这是 RP 密钥持久化的**唯一授权落点**（与身份密钥导出器只许 state.rs 调同一口径，INV-P18 判据 C）。
        "identity",
        // 2026-11-15：db/device_auth.rs 的私钥列改为「**平台密钥库信封**」（Windows DPAPI /
        // Android Keystore）—— 落库前封、读库后开，都在 `rp_key_store`（device-auth 域）里。
        // 所以本域确实消耗 device-auth；走 `use` 口径（不许内联全路径，见上面的说明）。
        "device-auth",
      ], // 2026-09-28 #122 第二段起这是**真生产依赖**：db/messages.rs 的 mention_targets 列存的就是 protocol::MentionTarget，解码走 protocol::parse_mention_targets_column（三态规则只此一家，不在 db 里另写一份）。
      notes:
        "⚠️ **耦合热点**：`db::` 被 13 个文件引用，横跨 network/、transport/、mesh/、content/、file_relay、notifications、export、commands、state —— 即**传输层直接写库**。架构上最值得收口的一处（Phase 7）。",
    },

    // -------------------------------------------------------------------------
    //  9. 平台外壳
    // -------------------------------------------------------------------------
    {
      id: "platform",
      name: "平台外壳",
      tier: "L2",
      paths: [
        "src-tauri/src/menu.rs", // macOS 专属（模块级 cfg，lib.rs:29）
        "src-tauri/src/external_link_window.rs", // 桌面外链窗：远程页面隔离、精确来源桥与系统浏览器交接
        "src-tauri/src/tray.rs",
        "src-tauri/src/restart.rs", // 一键重启入口（托盘/横幅共用；销毁单实例锁 + 有界收尾 + re-exec）
        "src-tauri/src/macos_window.rs", // macOS 专属（lib.rs:40）
        "src-tauri/src/macos_heic.rs", // macOS ImageIO HEIC/HEIF → JPEG（发送边界转码）
        "src-tauri/src/window_chrome.rs", // Windows 系统圆角（DWM）；非 Windows 上是 no-op，与 macos_window 对称
        "src-tauri/src/macos_bookmark.rs", // macOS 专属（lib.rs:46）
        "src-tauri/src/win_shortcut.rs", // Windows 专属入口（模块在 test 构建下也编译，跑 .lnk 解析单测）
        "src-tauri/src/open_path.rs",
        "src-tauri/src/android_open.rs", // Android 专属
        "src-tauri/src/android_apk_install.rs", // Android 专属：应用内升级的安装 JNI 桥（PackageInstaller）
        "src-tauri/src/android_update_core.rs", // 安卓升级纯逻辑（清单/版本/sha256）；android 目标与测试构建编译
        "src-tauri/src/android_background.rs", // Android 专属（桥）+ 其它平台的空桩，见 ADR-0022
        "src-tauri/src/jni_method.rs", // Android 专属
        "src-tauri/src/notifications.rs",
        "src-tauri/src/user_dirs.rs",
        // 系统分享目标的**平台写入端**（2026-11-15）：macOS Share Extension 与
        // Windows MSIX shareTarget 的源码在这两个目录里 —— 它们由各自的平台工程
        // 编译打包（本仓的 Cargo 链产不出），但协议与主应用读取端同源，归平台域。
        "platform",
      ],
      invariants: [
        // ↓ 2026-10-14 补登，口径同「本节/其判据点名的实现落在本域 paths 上」：
        "INV-P32", // 单实例：回显动作就是本域 tray.rs 的 `show_main_window`（单实例插件注册处调它）；判定出口 `allow_second_instance_launch` 在 lib.rs —— 那是装配模块，本守门刻意不给它领域归属
        "INV-P33", // 重复好友事件不许重复弹通知：通知出口 = 本域 notifications.rs 的 show_if_enabled / show_click_if_enabled（幂等判据那一家在 transport）
      ],
      activeHome: "src-tauri/src/menu.rs",
      enforce: false,
      consumes: ["persistence", "messaging", "device-auth", "transport"], // user_dirs.rs 用 db；tray.rs 取协议里的版本号做 tooltip（与「关于」页同一份 current_app_version）；notifications.rs 仅引用 state(装配)；android_open/jni_method 互引(同域)；external_link_window.rs 复用 share_protocol 的分享/认证深链解析；transport：后台通知在 mention_ids 缺省时复用 resolve_nickname 与 text_mentions_token 判「有人@我」
      notes:
        "按平台分：menu / macos_bookmark / macos_window 是 macOS 专属（模块级 `#[cfg(target_os = \"macos\")]`）；win_shortcut 是 Windows 专属（`reconcile_once` 走 `#[cfg(windows)]`，纯解析/判据在测试构建下跨平台）；android_open / jni_method 是 Android 专属（整个模块 cfg 掉）；android_background 也只做 Android 的桥，但**模块本身不加 cfg** —— 它给非 Android 目标留了三个空实现，好让 network/ 与 commands/ 的调用点一处 cfg 都不写（见该文件头第 3 条与 ADR-0022）。这些平台差异正是 Phase 2/4 两条腿存在的原因。",
    },

    // -------------------------------------------------------------------------
    //  10. 可观测性
    // -------------------------------------------------------------------------
    {
      id: "observability",
      name: "可观测性",
      tier: "L2",
      // 只认领后端：它的 UI（LogViewer / DevDiagPanel）物理上住在 presentation 的地盘（src/components）
      paths: [
        // 2026-10-29 INV-P16 窄口挂码。这份文件挂在"给人看的那句话"上的机器可读标签，
        // 两个读者：日志按 `code=` 检索（与 logging/diagnostics 同一族），前端 `src/utils/errors.ts`
        // 按它分档（不再按中文文案分档）。**领域归属刻意选 observability 而不是 presentation**：
        // `transport` 与 `files` 都已声明 consumes observability ⇒ 不新增一条跨域耦合；
        // 挂到呈现层会当场把「判据看不见的内联跨域引用」棘轮顶上一档（实测 6 → 8）。
        // 内部收尾判断的结构化家（`send_retry_verdict` / `FailReason` 九档）仍归 files 域。
        "src-tauri/src/error_codes.rs",
        "src-tauri/src/logging.rs",
        "src-tauri/src/db_hold.rs",
        // 5.0.37 的诊断包出口：它只做一件事 —— 把 logging.rs 落在磁盘上的那三份文件
        // 脱敏之后交出去，所以归属在本域，不在 commands 那一域。
        "src-tauri/src/diagnostics.rs",
        // 2026-10-27 Windows 崩溃归因补的那一层：进程工作集/私有提交量/系统还能提交多少/
        // GDI·USER 句柄/正在读的帧字节聚合。接在三个已有出口上 —— `logging.rs` 的现场通道、
        // `watchdog.rs` 的 HANG 行、`lib.rs` 的分配失败钩子。它自己只 `use crate::logging::now_ms`
        // （同域 self）⇒ 本域的叶子性没变；被别的域单向调用正是叶子域该有的样子。
        "src-tauri/src/mem_diag.rs",
        // 2026-11-03 闪退取证第 2 项：SIGTERM 留痕。sigwait 线程收到信号先走
        // `logging::crash_note` 写 code=SIGTERM_RECEIVED（本域现场通道），再触发正常退出
        // 让下一轮 `classify_previous_exit` 分得开「被外部杀」与「崩溃」。只依赖本域
        // logging（同域 self）+ 装配层的 AppHandle ⇒ 叶子性不变。
        "src-tauri/src/signals.rs",
        // 2026-11-04 卡死审计：非 db 锁的具名持锁观测（`LOCK_HELD_LONG` + HANG 的 `locks=`）。
        // 与 `db_hold.rs` 同一族：只观测、不改业务；依赖 `logging::Logger`（同域 self）与
        // `state.rs` 的装配，所以仍然落在这个叶子域里。
        "src-tauri/src/lock_watch.rs",
        // 2026-12-04 tokio I/O 驱动 panic 取证：panic 现场行末尾追加 pid/tid/线程名 +
        // 32 帧地址（正式包继续 strip，符号由 CI 归档的 PDB 离线还原）。只依赖标准库
        // 与本域 logging 的固定栈缓冲接口，不跨域。
        "src-tauri/src/panic_stack.rs",
        // 同一事故的另一格：启动时只读采集 Windows 事件日志（上次异常窗口），写一份
        // 每次重写、硬上限 64 KiB 的独立文件；只依赖本域 logging（同域 self）。
        "src-tauri/src/event_log.rs",
      ],
      invariants: ["INV-P16"],
      activeHome: "src-tauri/src/logging.rs",
      enforce: false,
      // 仍是叶子域：diagnostics.rs 只 `use crate::logging`（同域 self），不跨出去。
      consumes: [],
      notes:
        "本项目最强项（结构化日志 + 日志窗口 + 诊断面板 + CHANGELOG 里大量「真机日志定位」）。Phase 8 要补的是**按 msg_id 串起一条消息的生命周期**（Trace）。另有 logs.html 作为独立日志窗口入口。",
    },

    // -------------------------------------------------------------------------
    //  11. 呈现层
    // -------------------------------------------------------------------------
    {
      id: "presentation",
      name: "呈现层",
      tier: "L2",
      paths: [
        "src/App.vue",
        "src/router",
        "src/stores",
        "src/components",
        "src/composables",
        "src/api",
        "src/directives", // 渲染层指令（v-press-ripple 等）：只改 DOM/动画表现，不碰数据与 IPC
        "src/utils",
        // 构建期静态样式（代码高亮主题）与前端 Worker：都是呈现层的实现，不单独成域。
        "src/styles",
        "src/workers",
        "src/updater", // 更新状态机与 Tauri 适配器（前端侧，IPC 仍走 src/api 门面）
              // 2026-11-16 阶段 2：「我的网络」的拖拽位置偏好走 settings 表，
        // 它只是本机呈现偏好（不进网络协议）⇒ 归呈现层。
        "src-tauri/src/commands/topology.rs",
      ],
      invariants: [
        // ↓ 2026-10-14 补登，口径 = 「本节正文或其钩子点名的实现/判据落在本域 paths 上」
        // （本域 paths 含 src/utils、src/stores、src/components、src/composables；下面每条都按这个口径核过实物）：
        "INV-P24", // 老对端没带新增那三格时「沿用已知值」的前端一半：src/utils/todos.ts 的 carryAbsentTodoFields
        "INV-P27", // 「用户在看这个会话」只有一个口径：src/utils/messages.ts 的 messageMentionsMe（判据在 messages.test.ts / designGuards.test.ts）
        "INV-P29", // 短码只是显示态：src/utils/todos.ts（字母按 kind+actor 现推，卡片/看板/详情同一套号）
        "INV-P30", // 派生状态唯一事实源：src/utils/friendOnline.ts 的 markFriendsOnlineFrom；另两条判据是形状判据（retrySend.test.ts、channelState.test.ts），判的是 src/stores 里那一份
        "INV-P31", // 表现层交互：src/utils/designGuards.test.ts 的 ① 悬停揭示兜底与 ⑧ 小尺寸热区两格（真源护栏在 scripts/check-ui-runtime.mjs）
      ],
      activeHome: "src/stores",
      enforce: false,
      consumes: ["persistence"], // 2026-11-16 阶段 2：「我的网络」拖拽位置落 settings 表（本机偏好，不进协议） // 前端域:本守门不扫 src/*(避跨 parser,且 utils/Api/组件相互 import 模式与后端 crate 不同),见 check-domain-deps.mjs 头部注释
      notes:
        "⚠️ **没有领域边界**：`src/stores` 只有 3 个文件、`src/utils` 是平铺的一堆 —— **行数与个数一律现算，不许抄在图上**：`wc -l src/stores/*.ts`、`ls src/utils | wc -l`（截至 2026-09-28 现算：stores 共 3427 行、useChatStore.ts 2276 行、utils 119 个文件）。前端状态串味最容易产生 UI 回归 —— 拆分优先级高于后端大文件（Phase 7）。前端已有一整套源码扫描护栏（utils/designGuards.ts）。",
    },
  ],
};
