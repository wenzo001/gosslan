// Inject the system-bar appearance bridge into the generated Android MainActivity.
//
// `tauri android init` regenerates the whole `gen/android` tree. The committed
// MainActivity already has this block, but CI regenerates the project before the
// build, so the injector must be able to put it back. Keep the block and its
// imports together here so the committed copy and the generated copy cannot
// drift into two different implementations.

const IMPORTS = [
  ["android.content.res.Configuration", "import android.content.res.Configuration\n"],
  ["android.webkit.JavascriptInterface", "import android.webkit.JavascriptInterface\n"],
  ["android.webkit.WebView", "import android.webkit.WebView\n"],
  ["androidx.annotation.Keep", "import androidx.annotation.Keep\n"],
  ["androidx.core.view.WindowCompat", "import androidx.core.view.WindowCompat\n"],
];

const BLOCK = `  // GOSSLAN_SYSTEM_BARS_BEGIN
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
  // GOSSLAN_SYSTEM_BARS_END
`;

/**
 * Return the Activity source with the bridge present. Already-injected source
 * is returned unchanged. Throws when the generated class shape changed enough
 * that the bridge cannot be placed safely (fail the build, do not ship half a fix).
 */
export function injectSystemBars(source) {
  if (source.includes("GosslanSystemBars")) return source;
  const newline = source.includes("\r\n") ? "\r\n" : "\n";
  const missing = IMPORTS.filter(([name]) => {
    const escaped = name.replaceAll(".", "\\.");
    return !new RegExp(`^import ${escaped}[ \\t]*\\r?$`, "m").test(source);
  });
  let next = source;
  if (missing.length) {
    next = next.replace(
      /(^package [^\r\n]+\r?\n)/m,
      `$1${newline}${missing.map(([, line]) => line.replaceAll("\n", newline)).join("")}`,
    );
  }
  const anchor = /^class MainActivity\s*:\s*TauriActivity\(\)\s*\{\s*\r?\n/m;
  if (!anchor.test(next)) {
    throw new Error("MainActivity: 找不到 class MainActivity : TauriActivity() { 锚点，无法注入系统栏桥接");
  }
  next = next.replace(anchor, (match) => `${match}${BLOCK.replaceAll("\n", newline)}`);
  return next;
}
