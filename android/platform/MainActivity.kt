package com.teee.sshlogviewer.mobile

import android.Manifest
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.content.pm.ActivityInfo
import android.content.pm.PackageManager
import android.content.res.Configuration
import android.graphics.Color
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.provider.OpenableColumns
import android.util.Base64
import android.view.View
import android.webkit.JavascriptInterface
import android.webkit.WebView
import androidx.activity.OnBackPressedCallback
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.contract.ActivityResultContracts
import androidx.core.view.ViewCompat
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.WindowInsetsControllerCompat
import androidx.lifecycle.lifecycleScope
import java.io.ByteArrayOutputStream
import java.net.InetAddress
import java.net.UnknownHostException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import org.json.JSONObject

class MainActivity : TauriActivity() {
    private val updates = UpdateInstaller(this)
    private var web: WebView? = null
    private var immersive = false
    private var permissionResult: ((Boolean) -> Unit)? = null
    private var pendingPickRequest: Int = -1

    private val requestLan = registerForActivityResult(ActivityResultContracts.RequestPermission()) {
        permissionResult?.invoke(it)
        permissionResult = null
    }

    private val pickDocument = registerForActivityResult(ActivityResultContracts.OpenDocument()) { uri ->
        val reqId = pendingPickRequest
        pendingPickRequest = -1
        if (reqId < 0) return@registerForActivityResult
        if (uri == null) {
            deliverPickResult(reqId, null)
            return@registerForActivityResult
        }
        lifecycleScope.launch {
            val payload = withContext(Dispatchers.IO) { readPickedUri(uri) }
            deliverPickResult(reqId, payload)
        }
    }

    private fun readPickedUri(uri: Uri): JSONObject {
        val out = JSONObject()
        var name = "file"
        contentResolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use { c ->
            if (c.moveToFirst()) {
                val idx = c.getColumnIndex(OpenableColumns.DISPLAY_NAME)
                if (idx >= 0) {
                    val v = c.getString(idx)
                    if (!v.isNullOrBlank()) name = v
                }
            }
        }
        val maxBytes = 64 * 1024 * 1024
        val buf = ByteArrayOutputStream()
        try {
            contentResolver.openInputStream(uri)?.use { input ->
                val chunk = ByteArray(32768)
                var total = 0
                while (true) {
                    val n = input.read(chunk)
                    if (n <= 0) break
                    total += n
                    if (total > maxBytes) {
                        out.put("error", "文件超过 64 MB 限制")
                        return out
                    }
                    buf.write(chunk, 0, n)
                }
            } ?: run {
                out.put("error", "无法打开所选文件")
                return out
            }
        } catch (e: Exception) {
            out.put("error", "读取文件失败：${e.message ?: "未知错误"}")
            return out
        }
        out.put("name", name)
        out.put("base64", Base64.encodeToString(buf.toByteArray(), Base64.NO_WRAP))
        return out
    }

    private fun deliverPickResult(reqId: Int, payload: JSONObject?) {
        runOnUiThread {
            if (!isDestroyed) {
                val arg = payload?.toString() ?: "null"
                web?.evaluateJavascript("window.lvFilePicked?.($reqId, $arg)", null)
            }
        }
    }

    private suspend fun isLocalHost(host: String): Boolean {
        if (host.endsWith(".local", ignoreCase = true)) return true
        return withContext(Dispatchers.IO) {
            try {
                InetAddress.getAllByName(host).any { ip ->
                    ip.isSiteLocalAddress || ip.isLinkLocalAddress ||
                        (ip.address.size == 16 && (ip.address[0].toInt() and 0xfe) == 0xfc)
                }
            } catch (_: UnknownHostException) {
                false
            }
        }
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        enableEdgeToEdge()
        super.onCreate(savedInstanceState)
        val content = findViewById<View>(android.R.id.content)
        ViewCompat.setOnApplyWindowInsetsListener(content) { view, insets ->
            val safe = insets.getInsets(
                WindowInsetsCompat.Type.systemBars() or WindowInsetsCompat.Type.displayCutout()
                    or WindowInsetsCompat.Type.ime()
            )
            val topPad = if (immersive) 0 else safe.top
            view.setPadding(safe.left, topPad, safe.right, safe.bottom)
            WindowInsetsCompat.CONSUMED
        }
        ViewCompat.requestApplyInsets(content)
        updateBars(false)
    }

    private fun applyImmersive(enabled: Boolean) {
        immersive = enabled
        val bars = WindowCompat.getInsetsController(window, window.decorView)
        bars.systemBarsBehavior = WindowInsetsControllerCompat.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE
        if (enabled) {
            bars.hide(WindowInsetsCompat.Type.statusBars())
        } else {
            bars.show(WindowInsetsCompat.Type.statusBars())
        }
        findViewById<View>(android.R.id.content)?.let(ViewCompat::requestApplyInsets)
    }

    private fun updateBars(dark: Boolean) {
        val bars = WindowCompat.getInsetsController(window, window.decorView)
        bars.isAppearanceLightStatusBars = !dark
        bars.isAppearanceLightNavigationBars = !dark
        findViewById<View>(android.R.id.content).setBackgroundColor(
            Color.parseColor(if (dark) "#131d2c" else "#f3f6fa")
        )
    }

    override fun onWebViewCreate(webView: WebView) {
        super.onWebViewCreate(webView)
        web = webView
        updates.attach(webView)
        webView.settings.allowFileAccess = false
        webView.settings.allowContentAccess = false
        webView.addJavascriptInterface(object {
            @JavascriptInterface
            fun presetWebNodes(): String =
                resources.openRawResource(R.raw.lv_web_nodes).bufferedReader().use { it.readText() }

            @JavascriptInterface
            fun setDarkMode(dark: Boolean) {
                runOnUiThread { if (!isDestroyed) updateBars(dark) }
            }

            @JavascriptInterface
            fun setImmersive(enabled: Boolean) {
                runOnUiThread { if (!isDestroyed) applyImmersive(enabled) }
            }

            @JavascriptInterface
            fun isLandscape(): Boolean =
                resources.configuration.orientation == Configuration.ORIENTATION_LANDSCAPE

            @JavascriptInterface
            fun setLandscape(landscape: Boolean) {
                runOnUiThread {
                    if (!isDestroyed) {
                        requestedOrientation = if (landscape) {
                            ActivityInfo.SCREEN_ORIENTATION_SENSOR_LANDSCAPE
                        } else {
                            ActivityInfo.SCREEN_ORIENTATION_SENSOR_PORTRAIT
                        }
                    }
                }
            }

            @JavascriptInterface
            fun unlockOrientation() {
                runOnUiThread {
                    if (!isDestroyed) {
                        requestedOrientation = ActivityInfo.SCREEN_ORIENTATION_FULL_USER
                    }
                }
            }

            @JavascriptInterface
            fun copyText(text: String): Boolean {
                return try {
                    val cm = getSystemService(Context.CLIPBOARD_SERVICE) as ClipboardManager
                    cm.setPrimaryClip(ClipData.newPlainText("LogViewer", text))
                    true
                } catch (_: Exception) {
                    false
                }
            }

            @JavascriptInterface
            fun pickFile(requestId: Int, mime: String) {
                runOnUiThread {
                    if (isDestroyed || pendingPickRequest >= 0) {
                        deliverPickResult(requestId, null)
                        return@runOnUiThread
                    }
                    pendingPickRequest = requestId
                    try {
                        val types = if (mime.isBlank()) arrayOf("*/*") else arrayOf(mime, "*/*")
                        pickDocument.launch(types)
                    } catch (_: Exception) {
                        pendingPickRequest = -1
                        deliverPickResult(requestId, null)
                    }
                }
            }

            @JavascriptInterface
            fun checkHostAccess(host: String, request: Int) {
                lifecycleScope.launch {
                    val finish: (Boolean) -> Unit = { granted ->
                        if (!isDestroyed) {
                            web?.evaluateJavascript("window.lvHostAccess?.($request, $granted)", null)
                        }
                    }
                    if (Build.VERSION.SDK_INT < 37 ||
                        checkSelfPermission(Manifest.permission.ACCESS_LOCAL_NETWORK) == PackageManager.PERMISSION_GRANTED ||
                        !isLocalHost(host)
                    ) {
                        finish(true)
                    } else if (permissionResult == null) {
                        permissionResult = finish
                        requestLan.launch(Manifest.permission.ACCESS_LOCAL_NETWORK)
                    } else {
                        finish(false)
                    }
                }
            }
        }, "LvAndroid")

        onBackPressedDispatcher.addCallback(this, object : OnBackPressedCallback(true) {
            override fun handleOnBackPressed() {
                web?.evaluateJavascript("window.lvBack && window.lvBack()") { handled ->
                    if (handled != "true" && !isFinishing && !isDestroyed) {
                        moveTaskToBack(true)
                    }
                }
            }
        })
    }

    override fun onConfigurationChanged(newConfig: Configuration) {
        super.onConfigurationChanged(newConfig)
        val land = newConfig.orientation == Configuration.ORIENTATION_LANDSCAPE
        runOnUiThread {
            if (!isDestroyed) {
                web?.evaluateJavascript("window.lvOrientationChange?.($land)", null)
                findViewById<View>(android.R.id.content)?.let(ViewCompat::requestApplyInsets)
            }
        }
    }

    override fun onDestroy() {
        updates.detach()
        web?.removeJavascriptInterface("LvAndroid")
        web = null
        super.onDestroy()
    }
}
