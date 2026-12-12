package dev.pocoremote.companion

import android.Manifest
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.pm.PackageManager
import android.os.Build
import android.os.Bundle
import android.widget.Toast
import androidx.activity.ComponentActivity
import androidx.activity.SystemBarStyle
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.Card
import androidx.compose.material3.CardDefaults
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.darkColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.core.content.ContextCompat
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.lifecycle.compose.LocalLifecycleOwner
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

private val PocoYellow = Color(0xFFFFD400)
private val PocoInk = Color(0xFF111318)
private val SurfaceDark = Color(0xFF161B24)
private val CanvasDark = Color(0xFF0E1117)
private val SignalEmerald = Color(0xFF34D399)
private val DangerRed = Color(0xFFF87171)

private val PocoDarkColors = darkColorScheme(
    primary = PocoYellow,
    onPrimary = PocoInk,
    background = CanvasDark,
    surface = SurfaceDark,
    onBackground = Color(0xFFF1F5F9),
    onSurface = Color(0xFFF1F5F9),
    error = DangerRed,
)

class MainActivity : ComponentActivity() {

    private val notificationPermissionLauncher =
        registerForActivityResult(ActivityResultContracts.RequestPermission()) { }

    override fun onCreate(savedInstanceState: Bundle?) {
        enableEdgeToEdge(
            statusBarStyle = SystemBarStyle.dark(android.graphics.Color.TRANSPARENT),
            navigationBarStyle = SystemBarStyle.dark(android.graphics.Color.TRANSPARENT),
        )
        super.onCreate(savedInstanceState)

        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            if (ContextCompat.checkSelfPermission(
                    this,
                    Manifest.permission.POST_NOTIFICATIONS
                ) != PackageManager.PERMISSION_GRANTED
            ) {
                notificationPermissionLauncher.launch(Manifest.permission.POST_NOTIFICATIONS)
            }
        }

        setContent {
            MaterialTheme(colorScheme = PocoDarkColors) {
                Surface(modifier = Modifier.fillMaxSize(), color = CanvasDark) {
                    CompanionScreen()
                }
            }
        }
    }
}

@Composable
private fun CompanionScreen() {
    val context = LocalContext.current
    val lifecycleOwner = LocalLifecycleOwner.current
    val store = remember { TunnelStore(context) }
    val scope = rememberCoroutineScope()
    val runtime by TunnelForegroundService.state.collectAsState()

    var trustedPcs by remember { mutableStateOf(store.getTrustedPcs()) }
    var pcTicketInput by remember { mutableStateOf("") }
    var adbReadyManual by remember { mutableStateOf(false) }
    var usbDebuggingEnabled by remember {
        mutableStateOf(DeviceTelemetryCollector.isUsbDebuggingEnabled(context))
    }
    var batteryIgnored by remember {
        mutableStateOf(DeviceTelemetryCollector.isBatteryOptimizationIgnored(context))
    }
    var statusBanner by remember { mutableStateOf<String?>(null) }

    val phoneEndpointId = remember { store.getEndpointId() }
    val phoneTicketUri = remember(runtime.homeRelayUrl) {
        store.createPhoneTicketUri(
            deviceName = "${Build.MODEL} (HyperOS 4)",
            homeRelayUrl = runtime.homeRelayUrl,
        )
    }

    DisposableEffect(lifecycleOwner) {
        val observer = LifecycleEventObserver { _, event ->
            if (event == Lifecycle.Event.ON_RESUME) {
                usbDebuggingEnabled = DeviceTelemetryCollector.isUsbDebuggingEnabled(context)
                batteryIgnored = DeviceTelemetryCollector.isBatteryOptimizationIgnored(context)
            }
        }
        lifecycleOwner.lifecycle.addObserver(observer)
        onDispose { lifecycleOwner.lifecycle.removeObserver(observer) }
    }

    LaunchedEffect(Unit) {
        adbReadyManual = withContext(Dispatchers.IO) {
            TunnelForegroundService.probeAdbNow(store.getLocalAdbPort())
        }
    }

    val effectiveAdbReady = if (runtime.isRunning) runtime.localAdbReady else adbReadyManual

    Column(
        modifier = Modifier
            .fillMaxSize()
            .background(CanvasDark)
            .safeDrawingPadding()
            .verticalScroll(rememberScrollState())
            .padding(horizontal = 16.dp, vertical = 16.dp),
        verticalArrangement = Arrangement.spacedBy(14.dp),
    ) {
        Text(
            text = "POCO Remote Companion v${BuildConfig.VERSION_NAME}",
            style = MaterialTheme.typography.headlineSmall,
            fontWeight = FontWeight.Bold,
            color = PocoYellow,
        )
        Text(
            text = "POCO F7 / HyperOS 4 / Android 17 (API 37) — 4G/5G E2EE トンネル待機",
            style = MaterialTheme.typography.bodySmall,
            color = Color(0xFF9AA7BD),
        )

        statusBanner?.let { msg ->
            Card(colors = CardDefaults.cardColors(containerColor = Color(0xFF1F2937))) {
                Text(
                    text = msg,
                    modifier = Modifier.padding(12.dp),
                    style = MaterialTheme.typography.bodySmall,
                )
            }
        }

        runtime.lastError?.let { err ->
            Card(colors = CardDefaults.cardColors(containerColor = Color(0xFF3B1A1F))) {
                Text(
                    text = "エラー: $err",
                    modifier = Modifier.padding(12.dp),
                    color = DangerRed,
                    style = MaterialTheme.typography.bodySmall,
                )
            }
        }

        // 1. Live Service Status & Emergency Control
        Card(
            shape = RoundedCornerShape(14.dp),
            colors = CardDefaults.cardColors(containerColor = SurfaceDark),
            modifier = Modifier.fillMaxWidth(),
        ) {
            Column(
                modifier = Modifier.padding(16.dp),
                verticalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                Text("1. E2EE トンネル待機ステータス", fontWeight = FontWeight.Bold)
                Text(
                    text = if (runtime.isRunning) {
                        "状態: オンライン待機中 (PC 接続数: ${runtime.activePcSessions})"
                    } else {
                        "状態: 停止中"
                    },
                    color = if (runtime.isRunning) SignalEmerald else Color(0xFFFBBF24),
                    fontWeight = FontWeight.SemiBold,
                )
                Text(
                    text = "ローカル ADB (127.0.0.1:${store.getLocalAdbPort()}): " +
                        if (effectiveAdbReady) "稼働中 (OK)" else "停止中 — PCアプリの「ADB 5555 有効化」で有効化",
                    color = if (effectiveAdbReady) SignalEmerald else DangerRed,
                    style = MaterialTheme.typography.bodySmall,
                )
                Text(
                    text = "開発者オプション「USB デバッグ」: " +
                        if (usbDebuggingEnabled) {
                            "ON (Wi-Fi 切断後も 5555 維持可)"
                        } else {
                            "OFF — Wi-Fi 切断後も 5555 を維持するため必ず ON にしてください"
                        },
                    color = if (usbDebuggingEnabled) SignalEmerald else Color(0xFFFBBF24),
                    style = MaterialTheme.typography.bodySmall,
                )
                Text(
                    text = "端末 ID: ${phoneEndpointId.take(20)}…",
                    fontFamily = FontFamily.Monospace,
                    style = MaterialTheme.typography.bodySmall,
                    color = Color(0xFF9AA7BD),
                )

                Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    if (!runtime.isRunning) {
                        Button(
                            onClick = { TunnelForegroundService.start(context) },
                            modifier = Modifier.weight(1f),
                        ) {
                            Text("リモート待機を開始", fontWeight = FontWeight.Bold)
                        }
                    } else {
                        OutlinedButton(
                            onClick = { TunnelForegroundService.stop(context) },
                            modifier = Modifier.weight(1f),
                        ) {
                            Text("待機を停止")
                        }
                        Button(
                            onClick = { TunnelForegroundService.emergencyDisconnect(context) },
                            colors = ButtonDefaults.buttonColors(
                                containerColor = DangerRed,
                                contentColor = PocoInk,
                            ),
                            modifier = Modifier.weight(1f),
                        ) {
                            Text("緊急切断", fontWeight = FontWeight.Bold)
                        }
                    }
                }

                Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    OutlinedButton(
                        onClick = {
                            scope.launch {
                                adbReadyManual = withContext(Dispatchers.IO) {
                                    TunnelForegroundService.probeAdbNow(store.getLocalAdbPort())
                                }
                                usbDebuggingEnabled =
                                    DeviceTelemetryCollector.isUsbDebuggingEnabled(context)
                                statusBanner = if (adbReadyManual) {
                                    "127.0.0.1:${store.getLocalAdbPort()} で adbd の稼働を確認しました！"
                                } else {
                                    "ローカル ADB が停止中です。開発者オプションで「USB デバッグ」を ON にした上で、Windows 11 アプリの「ADB 5555 有効化 (PS不要)」から有効化してください。"
                                }
                            }
                        },
                        modifier = Modifier.weight(1f),
                    ) {
                        Text("ADB 稼働チェック")
                    }
                    OutlinedButton(
                        onClick = { DeviceTelemetryCollector.openDeveloperOptions(context) },
                        modifier = Modifier.weight(1f),
                    ) {
                        Text("開発者オプション")
                    }
                }
            }
        }

        // 2. Zero-Trust Pairing with Windows 11 PC
        Card(
            shape = RoundedCornerShape(14.dp),
            colors = CardDefaults.cardColors(containerColor = SurfaceDark),
            modifier = Modifier.fillMaxWidth(),
        ) {
            Column(
                modifier = Modifier.padding(16.dp),
                verticalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                Text("2. Windows 11 PC との相互ペアリング", fontWeight = FontWeight.Bold)
                Text(
                    text = "この POCO F7 のペアリングチケットをコピーし、Windows 11 アプリへ貼り付けてください。",
                    style = MaterialTheme.typography.bodySmall,
                    color = Color(0xFF9AA7BD),
                )
                OutlinedButton(
                    onClick = {
                        copyToClipboard(context, "POCO F7 Pairing Ticket", phoneTicketUri)
                        Toast.makeText(context, "端末チケットをコピーしました", Toast.LENGTH_SHORT).show()
                    },
                    modifier = Modifier.fillMaxWidth(),
                ) {
                    Text("POCO F7 のペアリングチケットをコピー")
                }

                Spacer(Modifier.height(4.dp))
                OutlinedTextField(
                    value = pcTicketInput,
                    onValueChange = { pcTicketInput = it },
                    label = { Text("Windows 11 PC のペアリング URI を貼り付け") },
                    placeholder = { Text("pocoremote://pair/v1/...") },
                    singleLine = false,
                    maxLines = 3,
                    modifier = Modifier.fillMaxWidth(),
                )
                Button(
                    onClick = {
                        runCatching { store.importPcPairingUri(pcTicketInput) }
                            .onSuccess { pc ->
                                trustedPcs = store.getTrustedPcs()
                                pcTicketInput = ""
                                TunnelForegroundService.notifyAllowlistChanged(context)
                                statusBanner =
                                    "PC「${pc.deviceName}」を許可しました（確認コード: ${pc.sasCode}）。Windows 側と一致することを確認してください。"
                            }
                            .onFailure { err ->
                                statusBanner = "ペアリング URI エラー: ${err.message}"
                            }
                    },
                    enabled = pcTicketInput.isNotBlank(),
                    modifier = Modifier.fillMaxWidth(),
                ) {
                    Text("信頼済み PC に追加", fontWeight = FontWeight.Bold)
                }

                if (trustedPcs.isNotEmpty()) {
                    Text(
                        text = "許可済み Windows PC (${trustedPcs.size})",
                        style = MaterialTheme.typography.labelLarge,
                        color = PocoYellow,
                    )
                    trustedPcs.forEach { pc ->
                        Row(
                            modifier = Modifier.fillMaxWidth(),
                            horizontalArrangement = Arrangement.SpaceBetween,
                        ) {
                            Column(modifier = Modifier.weight(1f)) {
                                Text(pc.deviceName, fontWeight = FontWeight.SemiBold)
                                Text(
                                    text = "確認コード: ${pc.sasCode} / ${pc.endpointId.take(12)}…",
                                    fontFamily = FontFamily.Monospace,
                                    style = MaterialTheme.typography.bodySmall,
                                    color = Color(0xFF9AA7BD),
                                )
                            }
                            OutlinedButton(
                                onClick = {
                                    store.removeTrustedPc(pc.endpointId)
                                    trustedPcs = store.getTrustedPcs()
                                    scope.launch(Dispatchers.IO) {
                                        TunnelForegroundService.revokePcLive(pc.endpointId)
                                    }
                                }
                            ) {
                                Text("解除", color = DangerRed)
                            }
                        }
                    }
                }
            }
        }

        // 3. HyperOS 4 Background Protection Checklist
        Card(
            shape = RoundedCornerShape(14.dp),
            colors = CardDefaults.cardColors(containerColor = SurfaceDark),
            modifier = Modifier.fillMaxWidth(),
        ) {
            Column(
                modifier = Modifier.padding(16.dp),
                verticalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                Text("3. HyperOS 4 バックグラウンド保護チェック", fontWeight = FontWeight.Bold)
                Text(
                    text = "バッテリー最適化除外: " + if (batteryIgnored) "設定済み (OK)" else "未設定 (推奨)",
                    color = if (batteryIgnored) SignalEmerald else Color(0xFFFBBF24),
                    style = MaterialTheme.typography.bodySmall,
                )
                Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    OutlinedButton(
                        onClick = {
                            DeviceTelemetryCollector.openBatteryOptimizationSettings(context)
                            batteryIgnored =
                                DeviceTelemetryCollector.isBatteryOptimizationIgnored(context)
                        },
                        modifier = Modifier.weight(1f),
                    ) {
                        Text("バッテリー制限なし")
                    }
                    OutlinedButton(
                        onClick = { DeviceTelemetryCollector.openHyperOsAutostartSettings(context) },
                        modifier = Modifier.weight(1f),
                    ) {
                        Text("HyperOS 自動起動")
                    }
                }
                Text(
                    text = "※ HyperOS 4 ではタスクキル防止のため、最近使ったアプリ画面で本アプリを長押しして「ロック」アイコンを有効にしてください。",
                    style = MaterialTheme.typography.bodySmall,
                    color = Color(0xFF9AA7BD),
                )
            }
        }
    }
}

private fun copyToClipboard(context: Context, label: String, text: String) {
    val cm = context.getSystemService(Context.CLIPBOARD_SERVICE) as ClipboardManager
    cm.setPrimaryClip(ClipData.newPlainText(label, text))
}
