# Add project specific ProGuard rules here.
# You can control the set of applied configuration files using the
# proguardFiles setting in build.gradle.
#
# For more details, see
#   http://developer.android.com/guide/developing/tools/proguard.html

# If your project uses WebView with JS, uncomment the following
# and specify the fully qualified class name to the JavaScript interface
# class:
#-keepclassmembers class fqcn.of.javascript.interface.for.webview {
#   public *;
#}

# Uncomment this to preserve the line number information for
# debugging stack traces.
#-keepattributes SourceFile,LineNumberTable

# If you keep the line number information, uncomment this to
# hide the original source file name.
#-renamesourcefileattribute SourceFile


# btleplug 的 Android 后端（droidplug）用**类名**找自己的 Kotlin 实现
# （`find_class("com/nonpolynomial/btleplug/android/impl/Adapter")`）。
# R8 在 release 下会把这些类改名/删掉 —— 实测（dexdump 反查 4.1.9 的 release APK）：
# 整个 `com.nonpolynomial.btleplug.android.impl.*` **一个都不在** ⇒ 初始化失败 ⇒
# 随后 `Manager::new()` 走到 `global_adapter()` 直接 panic ⇒ 安卓 release 包
# "点添加好友/设置就闪退"（logcat 里就是那句 Droidplug has not been initialized）。
# 这是**只有 release 才会现形**的坑（debug 不混淆），所以必须显式 keep。
-keep class com.nonpolynomial.btleplug.** { *; }
-dontwarn com.nonpolynomial.btleplug.**

# GOSSLAN_JNI_BEGIN
# WebView 系统栏桥：页面通过 GosslanSystemBars.setDark 调用（release 下 JS 反射按方法名找）。
-keep class com.gosslan.app.MainActivity$* {
    @android.webkit.JavascriptInterface <methods>;
}
# Rust 用 JNI「名字 + 签名」直接调这些 Kotlin 方法（见 src-tauri/src/transport/ble_android.rs
# 里的 `kotlin_method!`）。release 构建会开 R8（`build.gradle.kts` 的 `isMinifyEnabled = true`），
# **实测**：不 keep 的话它们会被改名成 a/b/c/d/e —— debug 包不混淆，所以这个坑只在
# release 真机包上以 NoSuchMethodError 现形（蓝牙外设这条路径整个失效，日志里也没有线索）。
# 新增 JNI 方法时必须在这里补一行；护栏测试
# `release_keeps_every_kotlin_method_called_from_rust` 会盯着这件事。
# ⚠️ **必须是 `public static`**：Rust 侧用 `env.call_static_method(...)` 调它们
# （见 `transport/ble_android.rs` 的 `kotlin_method!` + `call_static_method`），
# 而 Kotlin 的 `@JvmStatic fun x()` 在 object 里会生成**两个**方法：带函数体的实例方法 +
# 一个**静态桥**。JNI 只认那个静态桥 —— 只写 `public boolean start();` 的话 R8 会认为
# 桥没人用（Kotlin 内部调用走实例方法）而**把它删掉**，真机日志是：
#   `JNI 调用失败：Method not found: start ()Z`（蓝牙外设起不来，central 不受影响）。
# 实例方法（`public final start()Z`）在 dex 里是**另一个**条目，JNI 找不到它。
-keep class com.gosslan.app.BlePeripheral {
    public static void stop();
    public static boolean start();
    public static boolean isConnected(java.lang.String);
    public static int payloadMtu(java.lang.String);
    public static boolean send(java.lang.String, byte[]);
    public static void requestAllPermissions();
    public static boolean hasRequiredPermissions();
    native <methods>;
}
# 「用系统里的其它应用打开收到的文件」的桥（见 gen/android/.../OpenWith.kt）。
# 两个名字都**只被 native 代码按名字**使用，R8 会把它们当成死代码改名/删掉：
#   · `OpenWith.openWith`  ← Rust 侧 JNI `call_static_method`（src-tauri/src/android_open.rs）；
#   · `OpenWithKt.nativeAttachOpenWith` ← Kotlin 调进 Rust 的 native 方法，JVM 是**按当前
#     方法名**去查符号的（`Java_com_gosslan_app_OpenWithKt_nativeAttachOpenWith`），
#     改名即 UnsatisfiedLinkError。
# 症状同样是"只有 release 真机包才现形"：点开文件 → NoSuchMethodError / UnsatisfiedLinkError。
# `native <methods>;` 里的 `<` 名字由护栏跳过（不需要在 Rust 侧有 kotlin_method! 登记）。
-keep class com.gosslan.app.OpenWith {
    public static java.lang.String openWith(java.lang.String, java.lang.String);
    public static java.lang.String saveWith(java.lang.String, java.lang.String);
    public static java.lang.String writeBytesWith(byte[], java.lang.String);
    public static java.lang.String convertHeicToJpeg(java.lang.String);
    public static boolean isHevcVideo(java.lang.String);
    public static boolean isMotionPhoto(java.lang.String);
}
-keep class com.gosslan.app.OpenWithKt {
    native <methods>;
}
# 后台连接的前台服务（见 gen/android/.../BackgroundService.kt 与 docs/adr/0022）。
# 这 5 个都是 Kotlin `companion object` 里 `@JvmStatic` 的方法 ⇒ 静态桥生成在
# `BackgroundService` **这个类**上（Rust 侧就是按 `com/gosslan/app/BackgroundService` 调的，
# 见 src-tauri/src/android_background.rs）。R8 在 release 下会把这些名字改掉，于是
# `start()` 直接 NoSuchMethodError —— 症状不是崩溃而是"锁屏后悄悄收不到消息"，
# 而这正是本 ADR 承诺要消灭的那一类静默故障。
# `lastStartError` 的返回类型写成 `java.lang.String`：Kotlin 侧是 `String?`，
# 但 JVM 描述符里没有可空这一档（`@JvmStatic fun lastStartError(): String?` 编译成
# `()Ljava/lang/String;`），Rust 侧登记的必须是同一个形状。
-keep class com.gosslan.app.BackgroundService {
    public static boolean start();
    public static boolean stop();
    public static boolean isRunning();
    public static int foregroundTypes();
    public static java.lang.String lastStartError();
}
# Kotlin 调进 Rust 的那一头：JVM 按**当前方法名**拼符号
# （`Java_com_gosslan_app_BackgroundServiceKt_nativeAttachBackground`），改名即 UnsatisfiedLinkError。
-keep class com.gosslan.app.BackgroundServiceKt {
    native <methods>;
}
# btleplug 的 Android 后端（droidplug）用**类名**找自己的 Kotlin 实现
# （`find_class("com/nonpolynomial/btleplug/android/impl/Adapter")`）。
# R8 在 release 下会把这些类改名/删掉 —— 实测（dexdump 反查 4.1.9 的 release APK）：
# 整个 `com.nonpolynomial.btleplug.android.impl.*` **一个都不在** ⇒ 初始化失败 ⇒
# 随后 `Manager::new()` 走到 `global_adapter()` 直接 panic ⇒ 安卓 release 包
# "点添加好友/设置就闪退"（logcat 里就是那句 Droidplug has not been initialized）。
# 这是**只有 release 才会现形**的坑（debug 不混淆），所以必须显式 keep。
# 规则抄自 btleplug 官方 README（Android 一节）：它的 Java 代码**只被 native 代码按名字调用**，
# R8 会当成死代码整包删掉 —— 实测（dexdump 反查 release APK）确实一个类都不剩，
# 于是 `platform::init()` 的 find_class 失败 ⇒ 之后 `Manager::new()` panic ⇒ 闪退。
-keep class com.nonpolynomial.** { *; }
-keep class io.github.gedgygedgy.** { *; }
-dontwarn com.nonpolynomial.**
-dontwarn io.github.gedgygedgy.**
# RP 绑定私钥的 Android Keystore 桥（见 gen/android/.../KeyVault.kt）。
# Rust 侧用 JNI `call_static_method` 调这 2 个 `@JvmStatic` 方法（src-tauri/src/rp_key_store/keystore_android.rs）；
# R8 改名后 release 真机上「授权第三方应用」会直接失败（debug 包不混淆，开发期完全看不见）。
# `sealSecret` / `openSecret` 的返回类型是 `String?`，JVM 描述符里没有可空这一档 ⇒ `java.lang.String`。
-keep class com.gosslan.app.KeyVault {
    public static java.lang.String sealSecret(java.lang.String, java.lang.String);
    public static java.lang.String openSecret(java.lang.String, java.lang.String);
}
# Kotlin 调进 Rust 的那一头：JVM 按**当前方法名**拼符号
#（`Java_com_gosslan_app_KeyVaultKt_nativeAttachKeyVault`），改名即 UnsatisfiedLinkError。
-keep class com.gosslan.app.KeyVaultKt {
    native <methods>;
}
# 应用内升级的安装桥（见 gen/android/.../ApkInstaller.kt）。# Rust 侧用 JNI `call_static_method` 调这 4 个 `@JvmStatic` 方法；R8 改名后 release 真机上
# 点「安装」只会得到 NoSuchMethodError（debug 包不混淆，所以开发期完全看不见）。
# `install` / `inspect` 的返回类型是 `String?`，JVM 描述符里没有可空这一档 ⇒ `java.lang.String`。
-keep class com.gosslan.app.ApkInstaller {
    public static java.lang.String install(java.lang.String);
    public static java.lang.String inspect(java.lang.String);
    public static boolean canInstall();
    public static void openSettings();
}
# Kotlin 调进 Rust 的那一头：JVM 按**当前方法名**拼符号
#（`Java_com_gosslan_app_ApkInstallerKt_nativeOnInstallResult`），改名即 UnsatisfiedLinkError。
-keep class com.gosslan.app.ApkInstallerKt {
    native <methods>;
}
# GOSSLAN_JNI_END
