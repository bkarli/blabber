package com.tiberobo.blabber

import android.content.Context
import org.json.JSONObject

/** Small app settings, and the names push notifications show. */
object Prefs {
    private fun prefs(context: Context) = context.getSharedPreferences("blabber", Context.MODE_PRIVATE)

    fun soundEffects(context: Context) = prefs(context).getBoolean("soundEffectsEnabled", true)
    fun setSoundEffects(context: Context, on: Boolean) = prefs(context).edit().putBoolean("soundEffectsEnabled", on).apply()

    fun lastSpaceId(context: Context) = prefs(context).getString("lastSpaceId", null)
    fun setLastSpaceId(context: Context, id: String) = prefs(context).edit().putString("lastSpaceId", id).apply()

    fun pushEnabled(context: Context, identity: String) = prefs(context).getBoolean("pushEnabled.$identity", false)
    fun setPushEnabled(context: Context, identity: String, on: Boolean) =
        prefs(context).edit().putBoolean("pushEnabled.$identity", on).apply()
    fun forgetPush(context: Context, identity: String) = prefs(context).edit().remove("pushEnabled.$identity").apply()

    /**
     * Space and room names by id, so a push (which only carries ids) can say
     * "New message in #general" while the app isn't running. Kept on the
     * device only, like the spaces themselves.
     */
    fun saveNames(context: Context, names: Map<String, String>) =
        prefs(context).edit().putString("names", JSONObject(names).toString()).apply()

    fun name(context: Context, id: String): String? =
        runCatching { JSONObject(prefs(context).getString("names", "{}")!!).optString(id).ifEmpty { null } }.getOrNull()

    fun clearNames(context: Context) = prefs(context).edit().remove("names").apply()
}
