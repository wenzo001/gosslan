package com.gosslan.app

import android.content.res.Configuration
import android.os.Bundle
import android.webkit.JavascriptInterface
import android.webkit.WebView
import androidx.annotation.Keep
import androidx.core.view.WindowCompat
import androidx.activity.enableEdgeToEdge
import android.Manifest
import android.content.Intent
import android.content.pm.PackageManager
import android.os.Build
import androidx.core.app.ActivityCompat
import androidx.core.content.ContextCompat

class MainActivity : TauriActivity() {
  // Edge-to-edge uses the OS theme by default. The WebView can override it.
  private var contentDark: Boolean? = null

  private fun syncBarIcons() {
    val dark = contentDark ?: return
    val controller = WindowCompat.getInsetsController(window, window.decorView)
    controller.isAppearanceLightStatusBars = !dark
    controller.isAppearanceLightNavigationBars = !dark
  }

  override fun onWebViewCreate(webView: WebView) {
    super.onWebViewCreate(webView)
    webView.addJavascriptInterface(object {
      @Keep
      @JavascriptInterface
      fun setDark(dark: Boolean) {
        runOnUiThread {
          if (!isDestroyed && !isFinishing) {
            contentDark = dark
            syncBarIcons()
          }
        }
      }
    }, "GosslanSystemBars")
  }

  override fun onConfigurationChanged(newConfig: Configuration) {
    super.onConfigurationChanged(newConfig)
    syncBarIcons()
  }

  override fun onWindowFocusChanged(hasFocus: Boolean) {
    super.onWindowFocusChanged(hasFocus)
    if (hasFocus) syncBarIcons()
  }

  override fun onCreate(savedInstanceState: Bundle?) {
    enableEdgeToEdge()
    super.onCreate(savedInstanceState)
    // 权限弹框等**首帧画完**再弹：
    // 连续 post 两次 = 第一次 traversal（measure/layout/draw）结束之后才跑
    //（单次 post 会在 attach 阶段就执行，那时 WebView 还没被量过一次）。
    // 弹框若盖在首次布局上，前端读到的视口宽度会是兜底值 ⇒ 手机上判成桌面布局。
    window.decorView.post { window.decorView.post { requestRuntimePermissions() } }
    // BLE 外设角色（手机被电脑连）需要把 JavaVM 与类引用交给 Rust 侧：
    // 必须在 App 代码还在栈上时做（JNI 的 FindClass 依赖调用方的类加载器）。
    // 没开 bluetooth feature 时这行是安全的空操作（内部捕获 UnsatisfiedLinkError）。
    // 传 **this**（Activity）而不是 applicationContext：运行时权限弹框只能由 Activity 发起
    BlePeripheral.bootstrap(this)
    // 打开文件走 FileProvider（私有目录文件不能以 file:// 交给别的应用，见 OpenWith.kt）：
    // 缓存 applicationContext，并把 JavaVM / 类引用交给 Rust。同样必须在 App 代码还在栈上时做。
    OpenWith.bootstrap(applicationContext)
    // 局域网发现依赖组播/广播，Android 必须由应用持有组播锁才收得到（见 LanMulticast 注释）。
    LanMulticast.acquire(applicationContext)
    // 后台连接的前台服务（见 BackgroundService.kt 与 docs/adr/0022）：这里只把
    // applicationContext 与 JavaVM/类引用交给 Rust，**不启动服务**。
    // 启动由 Rust 侧在局域网通道起来时调（network::start），服务生命周期与它守的通道完全重合。
    BackgroundService.bootstrap(applicationContext)
    // 应用内升级：把 Activity 交给 ApkInstaller（PackageInstaller 的「待用户确认」Intent
    // 必须由 Activity 发起；安装结果与「未知来源」授权结果都经 onActivityResult 回来）。
    ApkInstaller.bootstrap(this)
    // RP 绑定私钥的 Android Keystore 桥：把 JavaVM 交给 Rust 侧（密钥库本身不需要
    // Context，但 JNI 的 FindClass 依赖调用方的类加载器 ⇒ 必须在这里交）。
    KeyVault.bootstrap(applicationContext)
  }

  // `onActivityResult` 在 ComponentActivity 里已 deprecated（推荐 ActivityResult API），
  // 但 Tauri 的 Activity 继承链与 `PackageInstaller` 的 legacy 兜底都靠这个回调，
  // 这里没有可选的新入口，按原样转发并显式抑制这条"覆盖已废弃成员"的告警。
  @Suppress("OVERRIDE_DEPRECATION")
  override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
    super.onActivityResult(requestCode, resultCode, data)
    ApkInstaller.onActivityResult(requestCode, resultCode)
  }

  /**
   * Android 13+ 运行时权限（附近设备 / 蓝牙 / 通知）。
   *
   * ⚠️ 调用点必须是 `window.decorView.post {}`（首次布局之后）：权限弹框如果盖在 WebView
   * 的**首次布局**上，前端 `matchMedia` 会读到兜底视口宽度（980px 档）⇒ 手机上判成"桌面"
   * ⇒ 首页渲染成三栏布局（用户 2026-09-21 实测）。前端另有平台优先兜底，两处互补。
   */
  private fun requestRuntimePermissions() {
    val permissions = mutableListOf<String>()
    if (Build.VERSION.SDK_INT >= 33) {
      permissions.add(Manifest.permission.NEARBY_WIFI_DEVICES)
      permissions.add(Manifest.permission.POST_NOTIFICATIONS)
    }
    if (Build.VERSION.SDK_INT >= 31) {
      permissions.add(Manifest.permission.BLUETOOTH_SCAN)
      permissions.add(Manifest.permission.BLUETOOTH_CONNECT)
    }
    val missing = permissions.filter {
      ContextCompat.checkSelfPermission(this, it) != PackageManager.PERMISSION_GRANTED
    }
    if (missing.isNotEmpty()) {
      ActivityCompat.requestPermissions(this, missing.toTypedArray(), 1001)
    }
  }
}
