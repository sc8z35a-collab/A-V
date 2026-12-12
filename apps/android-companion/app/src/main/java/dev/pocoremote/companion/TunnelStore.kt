package dev.pocoremote.companion

import android.content.Context
import android.content.SharedPreferences
import org.json.JSONArray
import org.json.JSONObject
import uniffi.tunnel_core.PairingRole
import uniffi.tunnel_core.computeVerificationCode
import uniffi.tunnel_core.createPairingTicketUri
import uniffi.tunnel_core.decodePairingTicketUri
import uniffi.tunnel_core.endpointIdFromSecretKey
import uniffi.tunnel_core.generateSecretKeyHex

data class TrustedPc(
    val endpointId: String,
    val deviceName: String,
    val sasCode: String,
)

/**
 * Local private storage for this POCO F7's persistent Ed25519 identity and Zero-Trust PC allowlist.
 */
class TunnelStore(context: Context) {
    private val prefs: SharedPreferences =
        context.getSharedPreferences("poco_remote_store", Context.MODE_PRIVATE)

    fun getOrCreateSecretKeyHex(): String {
        val existing = prefs.getString(KEY_SECRET_HEX, null)
        if (!existing.isNullOrBlank()) {
            return existing
        }
        val generated = generateSecretKeyHex()
        prefs.edit().putString(KEY_SECRET_HEX, generated).apply()
        return generated
    }

    fun getEndpointId(): String = endpointIdFromSecretKey(getOrCreateSecretKeyHex())

    fun getLocalAdbPort(): Int = prefs.getInt(KEY_ADB_PORT, 5555)

    fun setLocalAdbPort(port: Int) {
        prefs.edit().putInt(KEY_ADB_PORT, port.coerceIn(1024, 65535)).apply()
    }

    fun getTrustedPcs(): List<TrustedPc> {
        val raw = prefs.getString(KEY_TRUSTED_PCS, "[]") ?: "[]"
        val array = JSONArray(raw)
        val result = mutableListOf<TrustedPc>()
        for (i in 0 until array.length()) {
            val obj = array.getJSONObject(i)
            result.add(
                TrustedPc(
                    endpointId = obj.getString("endpointId"),
                    deviceName = obj.optString("deviceName", "Windows 11 PC"),
                    sasCode = obj.optString("sasCode", "------"),
                )
            )
        }
        return result
    }

    fun importPcPairingUri(uri: String): TrustedPc {
        val ticket = decodePairingTicketUri(uri.trim())
        val phoneId = getEndpointId()
        val sas = computeVerificationCode(phoneId, ticket.endpointId)
        val entry = TrustedPc(
            endpointId = ticket.endpointId,
            deviceName = ticket.deviceName,
            sasCode = sas,
        )
        val current = getTrustedPcs().filterNot { it.endpointId == entry.endpointId } + entry
        saveTrustedPcs(current)
        return entry
    }

    fun removeTrustedPc(endpointId: String) {
        val updated = getTrustedPcs().filterNot { it.endpointId == endpointId }
        saveTrustedPcs(updated)
    }

    fun createPhoneTicketUri(deviceName: String, homeRelayUrl: String?): String {
        return createPairingTicketUri(
            role = PairingRole.ANDROID_PHONE,
            endpointId = getEndpointId(),
            deviceName = deviceName,
            relayUrl = homeRelayUrl,
            adbPort = getLocalAdbPort().toUShort(),
        )
    }

    private fun saveTrustedPcs(list: List<TrustedPc>) {
        val array = JSONArray()
        list.forEach { pc ->
            array.put(
                JSONObject()
                    .put("endpointId", pc.endpointId)
                    .put("deviceName", pc.deviceName)
                    .put("sasCode", pc.sasCode)
            )
        }
        prefs.edit().putString(KEY_TRUSTED_PCS, array.toString()).apply()
    }

    companion object {
        private const val KEY_SECRET_HEX = "ed25519_secret_hex"
        private const val KEY_TRUSTED_PCS = "trusted_pcs_json"
        private const val KEY_ADB_PORT = "local_adb_port"
    }
}
