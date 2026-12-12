package dev.pocoremote.companion

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.os.Build
import android.os.IBinder
import androidx.core.app.NotificationCompat
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import uniffi.tunnel_core.AndroidTunnelService
import uniffi.tunnel_core.PhoneServerStatus
import uniffi.tunnel_core.TransportPolicy

data class CompanionRuntimeState(
    val isRunning: Boolean = false,
    val endpointId: String = "",
    val homeRelayUrl: String? = null,
    val activePcSessions: Int = 0,
    val connectedPcId: String? = null,
    val localAdbReady: Boolean = false,
    val adbPort: Int = 5555,
    val networkType: String = "--",
    val batteryPercent: Int = -1,
    val lastError: String? = null,
)

/**
 * Persistent Foreground Service hosting the shared Rust `tunnel-core` E2EE QUIC server on POCO F7.
 * Displays an always-visible notification with a 1-tap "Emergency Disconnect" action.
 */
class TunnelForegroundService : Service() {

    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    private var monitorJob: Job? = null

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onCreate() {
        super.onCreate()
        ensureNotificationChannel()
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        when (intent?.action) {
            ACTION_EMERGENCY_DISCONNECT -> {
                scope.launch {
                    nativeService?.emergencyDisconnect("user_tapped_notification_disconnect")
                    refreshStatusOnce()
                }
                return START_STICKY
            }
            ACTION_STOP -> {
                stopTunnelAndSelf()
                return START_NOT_STICKY
            }
            ACTION_REFRESH_ALLOWLIST -> {
                scope.launch {
                    val store = TunnelStore(applicationContext)
                    val srv = nativeService ?: return@launch
                    store.getTrustedPcs().forEach { pc ->
                        runCatching { srv.allowPc(pc.endpointId) }
                    }
                }
                return START_STICKY
            }
            else -> {
                startForegroundWithNotification(
                    "E2EE トンネルを起動中...",
                    "4G/5G 暗号化待機を準備しています"
                )
                startTunnel()
                return START_STICKY
            }
        }
    }

    override fun onDestroy() {
        monitorJob?.cancel()
        nativeService?.stop()
        scope.cancel()
        _state.value = _state.value.copy(
            isRunning = false,
            activePcSessions = 0,
            connectedPcId = null,
        )
        super.onDestroy()
    }

    private fun startTunnel() {
        scope.launch {
            try {
                val store = TunnelStore(applicationContext)
                val adbPort = store.getLocalAdbPort()
                val srv = nativeService ?: AndroidTunnelService().also { nativeService = it }
                val propReady = DeviceTelemetryCollector.detectAdbTcpPort() == adbPort
                val telemetry = DeviceTelemetryCollector.collect(applicationContext, adbPort, propReady)
                val allowedIds = store.getTrustedPcs().map { it.endpointId }

                val status = srv.start(
                    secretKeyHex = store.getOrCreateSecretKeyHex(),
                    allowedPcIds = allowedIds,
                    localAdbPort = adbPort.toUShort(),
                    customRelayUrl = null,
                    transportPolicy = TransportPolicy.AUTO_P2P,
                    initialTelemetry = telemetry,
                )
                publishStatus(status, telemetry.networkType, telemetry.batteryPercent, null)
                startMonitorLoop()
            } catch (e: Throwable) {
                _state.value = _state.value.copy(
                    isRunning = false,
                    lastError = e.message ?: e.toString(),
                )
                stopSelf()
            }
        }
    }

    private fun startMonitorLoop() {
        monitorJob?.cancel()
        monitorJob = scope.launch {
            while (isActive) {
                delay(3000L)
                refreshStatusOnce()
            }
        }
    }

    private fun refreshStatusOnce() {
        val srv = nativeService ?: return
        val store = TunnelStore(applicationContext)
        val adbPort = store.getLocalAdbPort()
        val status = srv.getStatus(store.getEndpointId(), adbPort.toUShort())
        val propReady = DeviceTelemetryCollector.detectAdbTcpPort() == adbPort
        val effectiveAdbReady = status.localAdbReady || propReady
        val telemetry = DeviceTelemetryCollector.collect(
            applicationContext,
            adbPort,
            effectiveAdbReady,
        )
        srv.updateTelemetry(telemetry)
        publishStatus(
            status.copy(localAdbReady = effectiveAdbReady),
            telemetry.networkType,
            telemetry.batteryPercent,
            null,
        )
    }

    private fun publishStatus(
        status: PhoneServerStatus,
        networkType: String,
        batteryPercent: Int,
        error: String?,
    ) {
        _state.value = CompanionRuntimeState(
            isRunning = status.isRunning,
            endpointId = status.endpointId,
            homeRelayUrl = status.homeRelayUrl,
            activePcSessions = status.activePcSessions.toInt(),
            connectedPcId = status.connectedPcId,
            localAdbReady = status.localAdbReady,
            adbPort = status.adbPort.toInt(),
            networkType = networkType,
            batteryPercent = batteryPercent,
            lastError = error,
        )

        val title = if (status.activePcSessions > 0u) {
            "PC からリモート操作中 (${status.activePcSessions} セッション)"
        } else {
            "POCO Remote 待機中 ($networkType)"
        }
        val adbText = if (status.localAdbReady) "ADB 準備完了" else "ADB 停止中(再有効化が必要)"
        val body = "$adbText / E2EE 保護有効 — タップでアプリ表示・緊急切断可"
        val nm = getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager
        nm.notify(NOTIFICATION_ID, buildNotification(title, body))
    }

    private fun stopTunnelAndSelf() {
        scope.launch {
            nativeService?.stop()
            stopForeground(STOP_FOREGROUND_REMOVE)
            stopSelf()
        }
    }

    private fun startForegroundWithNotification(title: String, body: String) {
        val notification = buildNotification(title, body)
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            startForeground(
                NOTIFICATION_ID,
                notification,
                ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC,
            )
        } else {
            startForeground(NOTIFICATION_ID, notification)
        }
    }

    private fun buildNotification(title: String, body: String): Notification {
        val openIntent = PendingIntent.getActivity(
            this,
            0,
            Intent(this, MainActivity::class.java),
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
        )
        val emergencyIntent = PendingIntent.getService(
            this,
            1,
            Intent(this, TunnelForegroundService::class.java).setAction(ACTION_EMERGENCY_DISCONNECT),
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
        )
        val stopIntent = PendingIntent.getService(
            this,
            2,
            Intent(this, TunnelForegroundService::class.java).setAction(ACTION_STOP),
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
        )

        return NotificationCompat.Builder(this, CHANNEL_ID)
            .setSmallIcon(android.R.drawable.stat_sys_data_bluetooth)
            .setContentTitle(title)
            .setContentText(body)
            .setOngoing(true)
            .setOnlyAlertOnce(true)
            .setContentIntent(openIntent)
            .addAction(0, "緊急切断", emergencyIntent)
            .addAction(0, "停止", stopIntent)
            .build()
    }

    private fun ensureNotificationChannel() {
        val nm = getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager
        val channel = NotificationChannel(
            CHANNEL_ID,
            "POCO Remote E2EE トンネル",
            NotificationManager.IMPORTANCE_LOW,
        ).apply {
            description = "Windows 11 からの暗号化リモート操作待機および緊急切断コントロール"
        }
        nm.createNotificationChannel(channel)
    }

    companion object {
        const val CHANNEL_ID = "poco_remote_tunnel"
        const val NOTIFICATION_ID = 7001

        const val ACTION_START = "dev.pocoremote.companion.ACTION_START"
        const val ACTION_STOP = "dev.pocoremote.companion.ACTION_STOP"
        const val ACTION_EMERGENCY_DISCONNECT = "dev.pocoremote.companion.ACTION_EMERGENCY_DISCONNECT"
        const val ACTION_REFRESH_ALLOWLIST = "dev.pocoremote.companion.ACTION_REFRESH_ALLOWLIST"

        @Volatile
        private var nativeService: AndroidTunnelService? = null

        private val _state = MutableStateFlow(CompanionRuntimeState())
        val state: StateFlow<CompanionRuntimeState> = _state.asStateFlow()

        fun start(context: Context) {
            val intent = Intent(context, TunnelForegroundService::class.java).setAction(ACTION_START)
            context.startForegroundService(intent)
        }

        fun stop(context: Context) {
            val intent = Intent(context, TunnelForegroundService::class.java).setAction(ACTION_STOP)
            context.startService(intent)
        }

        fun emergencyDisconnect(context: Context) {
            val intent = Intent(context, TunnelForegroundService::class.java)
                .setAction(ACTION_EMERGENCY_DISCONNECT)
            context.startService(intent)
        }

        fun notifyAllowlistChanged(context: Context) {
            if (_state.value.isRunning) {
                val intent = Intent(context, TunnelForegroundService::class.java)
                    .setAction(ACTION_REFRESH_ALLOWLIST)
                context.startService(intent)
            }
        }

        fun revokePcLive(pcEndpointId: String) {
            runCatching { nativeService?.revokePc(pcEndpointId) }
        }

        fun probeAdbNow(adbPort: Int): Boolean {
            return runCatching {
                val srv = nativeService ?: AndroidTunnelService().also { nativeService = it }
                val ready = srv.checkLocalAdbReady(adbPort.toUShort())
                _state.value = _state.value.copy(localAdbReady = ready)
                ready
            }.getOrDefault(false)
        }
    }
}
