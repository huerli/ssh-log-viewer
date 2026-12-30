package com.teee.sshlogviewer.mobile

import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.pm.PackageInfo
import android.content.pm.PackageInstaller
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.provider.Settings
import android.webkit.JavascriptInterface
import android.webkit.WebView
import androidx.activity.result.contract.ActivityResultContracts
import androidx.lifecycle.lifecycleScope
import java.io.File
import java.lang.ref.WeakReference
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import org.json.JSONObject

private fun Context.updatePrefs() = getSharedPreferences("lv.install", Context.MODE_PRIVATE)

@Suppress("DEPRECATION")
private val signatureFlags: Int
    get() = if (Build.VERSION.SDK_INT >= 28)
        PackageManager.GET_SIGNING_CERTIFICATES or PackageManager.GET_SIGNATURES
    else PackageManager.GET_SIGNATURES

@Suppress("DEPRECATION")
private fun PackageManager.installedPackageInfo(name: String, flags: Int): PackageInfo =
    if (Build.VERSION.SDK_INT >= 33) getPackageInfo(name, PackageManager.PackageInfoFlags.of(flags.toLong()))
    else getPackageInfo(name, flags)

@Suppress("DEPRECATION")
private fun PackageManager.archivePackageInfo(path: String, flags: Int): PackageInfo? =
    if (Build.VERSION.SDK_INT >= 33) getPackageArchiveInfo(path, PackageManager.PackageInfoFlags.of(flags.toLong()))
    else getPackageArchiveInfo(path, flags)

@Suppress("DEPRECATION")
private fun PackageInfo.signers(): Set<android.content.pm.Signature> {
    if (Build.VERSION.SDK_INT >= 28) {
        signingInfo?.let { info ->
            val certs = if (info.hasMultipleSigners()) info.apkContentsSigners
                else info.signingCertificateHistory ?: info.apkContentsSigners
            if (!certs.isNullOrEmpty()) return certs.toSet()
        }
    }
    return signatures?.toSet().orEmpty()
}

@Suppress("DEPRECATION")
private fun PackageInfo.code() = if (Build.VERSION.SDK_INT >= 28) longVersionCode else versionCode.toLong()

/** Only a version string is accepted from WebView. URL, path, package and signing cert are pinned. */
class UpdateInstaller(private val activity: MainActivity) {
    private var web: WebView? = null
    private val prefs by lazy { activity.updatePrefs() }
    private var busy = false
    private val settings = activity.registerForActivityResult(ActivityResultContracts.StartActivityForResult()) {
        val version = prefs.getString("permission", null) ?: return@registerForActivityResult
        prefs.edit().remove("permission").apply()
        if (allowed()) begin(version) else report("denied", version)
    }

    fun attach(view: WebView) {
        current = WeakReference(this)
        web = view
        view.addJavascriptInterface(this, "LvUpdates")
    }

    fun detach() {
        if (current.get() === this) current.clear()
        web?.removeJavascriptInterface("LvUpdates")
        web = null
    }

    private fun allowed() = Build.VERSION.SDK_INT < 26 || activity.packageManager.canRequestPackageInstalls()

    private fun report(status: String, version: String) {
        busy = false
        notifyPage(status, version)
    }

    private fun notifyPage(status: String, version: String) {
        web?.evaluateJavascript(
            "window.lvInstallState?.(" + JSONObject.quote(status) + "," + JSONObject.quote(version) + ")", null
        )
    }

    @JavascriptInterface
    fun completedVersion(): String {
        val target = prefs.getString("target", null) ?: return ""
        val installed = activity.packageManager.getPackageInfo(activity.packageName, 0).versionName
        if (target != installed) return ""
        prefs.edit().clear().apply()
        return target
    }

    @JavascriptInterface
    fun install(version: String, grant: Boolean) {
        if (!Regex("""[0-9]{1,4}\.[0-9]{1,3}\.[0-9]{1,3}""").matches(version)) return
        activity.runOnUiThread {
            if (busy || web == null || activity.isFinishing) return@runOnUiThread
            if (allowed()) {
                begin(version)
            } else if (!grant) {
                report("permission", version)
            } else {
                busy = true
                prefs.edit().putString("permission", version).apply()
                try {
                    settings.launch(Intent(Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES,
                        Uri.parse("package:" + activity.packageName)))
                } catch (_: Exception) {
                    prefs.edit().remove("permission").apply()
                    report("denied", version)
                }
            }
        }
    }

    private fun begin(version: String) {
        busy = true
        activity.lifecycleScope.launch {
            try {
                withContext(Dispatchers.IO) {
                    val file = File(activity.cacheDir,
                        "lv-updates/$version/android-universal/ssh-log-viewer-$version-android-universal.apk")
                    val pm = activity.packageManager
                    val self = pm.installedPackageInfo(activity.packageName, signatureFlags)
                    val pkg = pm.archivePackageInfo(file.path, signatureFlags)
                        ?: pm.archivePackageInfo(file.path, 0)
                    val selfSigners = self.signers()
                    val pkgSigners = pkg?.signers().orEmpty()
                    if (!file.isFile || file.canonicalFile != File(file.parentFile!!.canonicalFile, file.name) ||
                        pkg == null || pkg.packageName != self.packageName ||
                        pkg.versionName != version || pkg.code() <= self.code() ||
                        (pkgSigners.isNotEmpty() && selfSigners.isNotEmpty() && pkgSigners != selfSigners)
                    ) {
                        file.delete()
                        throw SecurityException()
                    }

                    withContext(Dispatchers.Main) { notifyPage("installing", version) }
                    val installer = pm.packageInstaller
                    val params = PackageInstaller.SessionParams(PackageInstaller.SessionParams.MODE_FULL_INSTALL)
                    params.setAppPackageName(self.packageName)
                    params.setSize(file.length())
                    if (Build.VERSION.SDK_INT >= 31) {
                        params.setRequireUserAction(PackageInstaller.SessionParams.USER_ACTION_NOT_REQUIRED)
                    }
                    val id = installer.createSession(params)
                    var submitted = false
                    try {
                        installer.openSession(id).use { session ->
                            file.inputStream().use { input ->
                                session.openWrite("base.apk", 0L, file.length()).use { output ->
                                    input.copyTo(output)
                                    session.fsync(output)
                                }
                            }
                            ensureActive()
                            val result = Intent(activity, UpdateReceiver::class.java).apply {
                                action = self.packageName + ".INSTALL." + id
                            }
                            val flags = if (Build.VERSION.SDK_INT >= 31) PendingIntent.FLAG_MUTABLE else 0
                            val receiver = PendingIntent.getBroadcast(activity, id, result, flags)
                            check(prefs.edit().putString("target", version).putInt("session", id).commit())
                            session.commit(receiver.intentSender)
                            submitted = true
                        }
                    } finally {
                        if (!submitted) {
                            runCatching { installer.abandonSession(id) }
                            prefs.edit().remove("target").remove("session").apply()
                        }
                    }
                }
            } catch (e: CancellationException) {
                throw e
            } catch (_: SecurityException) {
                report("invalid", version)
            } catch (_: Exception) {
                report("failed", version)
            }
        }
    }

    companion object {
        private var current = WeakReference<UpdateInstaller>(null)

        fun result(context: Context, intent: Intent) {
            val prefs = context.updatePrefs()
            val id = prefs.getInt("session", -1)
            val version = prefs.getString("target", null) ?: return
            if (id < 0 || intent.action != context.packageName + ".INSTALL." + id ||
                intent.getIntExtra(PackageInstaller.EXTRA_SESSION_ID, -1) != id) return
            val owner = current.get()
            val status = intent.getIntExtra(PackageInstaller.EXTRA_STATUS, PackageInstaller.STATUS_FAILURE)
            if (status == PackageInstaller.STATUS_PENDING_USER_ACTION) {
                @Suppress("DEPRECATION")
                val confirm = intent.getParcelableExtra<Intent>(Intent.EXTRA_INTENT)
                if (confirm != null && owner != null &&
                    runCatching { owner.activity.startActivity(confirm) }.isSuccess) return
                runCatching { context.packageManager.packageInstaller.abandonSession(id) }
            }
            prefs.edit().remove("session").apply()
            if (status == PackageInstaller.STATUS_SUCCESS) {
                val launch = context.packageManager.getLaunchIntentForPackage(context.packageName)
                if (launch != null) runCatching { context.startActivity(launch.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)) }
                return
            }
            prefs.edit().remove("target").apply()
            val error = when (status) {
                PackageInstaller.STATUS_FAILURE_ABORTED -> "cancelled"
                PackageInstaller.STATUS_FAILURE_STORAGE -> "storage"
                PackageInstaller.STATUS_FAILURE_BLOCKED -> "blocked"
                PackageInstaller.STATUS_FAILURE_CONFLICT,
                PackageInstaller.STATUS_FAILURE_INCOMPATIBLE -> "invalid"
                else -> "failed"
            }
            owner?.report(error, version)
        }
    }
}

class UpdateReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) = UpdateInstaller.result(context, intent)
}
