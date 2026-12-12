package dev.pocoremote.companion

import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.net.ConnectivityManager
import android.net.NetworkCapabilities
import android.net.Uri
import android.os.BatteryManager
import android.os.Build
import android.os.PowerManager
import android.provider.Settings
import uniffi.tunnel_core.DeviceTelemetry

/**
 * Collects live POCO F7 (HyperOS 4 / Android 17) hardware, battery, and 4G/5G network telemetry
 * and provides shortcuts to HyperOS background-protection settings.
 */
object DeviceTelemetryCollector {

    fun collect(context: Context, adbPort: Int, localAdbReady: Boolean): DeviceTelemetry {
        val batteryIntent = context.registerReceiver(
            null,
            IntentFilter(Intent.ACTION_BATTERY_CHANGED)
        )
        val level = batteryIntent?.getIntExtra(BatteryManager.EXTRA_LEVEL, -1) ?: -1
        val scale = batteryIntent?.getIntExtra(BatteryManager.EXTRA_SCALE, 100) ?: 100
        val batteryPct = if (level >= 0 && scale > 0) (level * 100) / scale else -1
        val status = batteryIntent?.getIntExtra(BatteryManager.EXTRA_STATUS, -1) ?: -1
        val isCharging = status == BatteryManager.BATTERY_STATUS_CHARGING ||
            status == BatteryManager.BATTERY_STATUS_FULL

        val model = buildString {
            if (!Build.MODEL.startsWith(Build.MANUFACTURER, ignoreCase = true)) {
                append(Build.MANUFACTURER).append(' ')
            }
            append(Build.MODEL)
        }.trim().ifEmpty { "POCO F7" }

        return DeviceTelemetry(
            deviceModel = model,
            androidVersion = "Android ${Build.VERSION.RELEASE} (API ${Build.VERSION.SDK_INT})",
            hyperosVersion = detectHyperOsVersion(),
            networkType = detectNetworkType(context),
            batteryPercent = batteryPct,
            isCharging = isCharging,
            localAdbReady = localAdbReady,
            adbPort = adbPort.toUShort(),
            recommendUhid = true,
        )
    }

    fun isBatteryOptimizationIgnored(context: Context): Boolean {
        val pm = context.getSystemService(Context.POWER_SERVICE) as? PowerManager ?: return false
        return pm.isIgnoringBatteryOptimizations(context.packageName)
    }

    fun openBatteryOptimizationSettings(context: Context) {
        val intent = Intent(Settings.ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS).apply {
            data = Uri.parse("package:${context.packageName}")
            addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        }
        try {
            context.startActivity(intent)
        } catch (_: Exception) {
            openAppDetailsSettings(context)
        }
    }

    /**
     * Launches Xiaomi HyperOS Autostart manager when present, falling back to App Info.
     */
    fun openHyperOsAutostartSettings(context: Context) {
        val candidates = listOf(
            ComponentName(
                "com.miui.securitycenter",
                "com.miui.permcenter.autostart.AutoStartManagementActivity"
            ),
            ComponentName(
                "com.miui.securitycenter",
                "com.miui.powerkeeper.ui.HiddenAppsConfigActivity"
            ),
        )
        for (component in candidates) {
            try {
                val intent = Intent().apply {
                    setComponent(component)
                    putExtra("package_name", context.packageName)
                    putExtra("package_label", "POCO Remote Companion")
                    addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                }
                context.startActivity(intent)
                return
            } catch (_: Exception) {
                // Try next vendor activity
            }
        }
        openAppDetailsSettings(context)
    }

    fun openAppDetailsSettings(context: Context) {
        val intent = Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS).apply {
            data = Uri.parse("package:${context.packageName}")
            addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        }
        context.startActivity(intent)
    }

    fun openDeveloperOptions(context: Context) {
        val intent = Intent(Settings.ACTION_APPLICATION_DEVELOPMENT_SETTINGS).apply {
            addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        }
        try {
            context.startActivity(intent)
        } catch (_: Exception) {
            val fallback = Intent(Settings.ACTION_DEVICE_INFO_SETTINGS).apply {
                addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            }
            runCatching { context.startActivity(fallback) }
        }
    }

    fun isUsbDebuggingEnabled(context: Context): Boolean {
        return try {
            Settings.Global.getInt(context.contentResolver, Settings.Global.ADB_ENABLED, 0) == 1
        } catch (_: Exception) {
            false
        }
    }

    /**
     * Reads `service.adb.tcp.port` non-destructively when permitted by SELinux.
     * Returns null if unset or restricted, so callers never open spurious TCP connections.
     */
    fun detectAdbTcpPort(): Int? {
        return try {
            val clazz = Class.forName("android.os.SystemProperties")
            val get = clazz.getMethod("get", String::class.java, String::class.java)
            val raw = (get.invoke(null, "service.adb.tcp.port", "") as? String)?.trim().orEmpty()
            val parsed = raw.toIntOrNull()
            if (parsed != null && parsed > 0) parsed else null
        } catch (_: Exception) {
            null
        }
    }

    private fun detectNetworkType(context: Context): String {
        val cm = context.getSystemService(Context.CONNECTIVITY_SERVICE) as? ConnectivityManager
            ?: return "Unknown"
        val active = cm.activeNetwork ?: return "Offline"
        val caps = cm.getNetworkCapabilities(active) ?: return "Offline"
        return when {
            caps.hasTransport(NetworkCapabilities.TRANSPORT_CELLULAR) -> "4G/5G Cellular"
            caps.hasTransport(NetworkCapabilities.TRANSPORT_WIFI) -> "Wi-Fi"
            caps.hasTransport(NetworkCapabilities.TRANSPORT_ETHERNET) -> "Ethernet"
            else -> "Connected"
        }
    }

    private fun detectHyperOsVersion(): String {
        return try {
            val clazz = Class.forName("android.os.SystemProperties")
            val get = clazz.getMethod("get", String::class.java, String::class.java)
            val osName = get.invoke(null, "ro.mi.os.version.name", "") as String
            val inc = get.invoke(null, "ro.mi.os.version.incremental", "") as String
            when {
                osName.isNotBlank() && inc.isNotBlank() -> "HyperOS $osName ($inc)"
                osName.isNotBlank() -> "HyperOS $osName"
                else -> "HyperOS 4"
            }
        } catch (_: Exception) {
            "HyperOS 4"
        }
    }
}
