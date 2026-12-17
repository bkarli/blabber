package com.tiberobo.blabber.background

import android.content.Context
import androidx.security.crypto.EncryptedSharedPreferences
import androidx.security.crypto.MasterKey
import androidx.work.Constraints
import androidx.work.CoroutineWorker
import androidx.work.ExistingPeriodicWorkPolicy
import androidx.work.NetworkType
import androidx.work.PeriodicWorkRequestBuilder
import androidx.work.WorkManager
import androidx.work.WorkerParameters
import com.tiberobo.blabber.BlabberApplication
import com.tiberobo.blabber.push.Notifications
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import java.util.concurrent.TimeUnit

/**
 * Background checks, the counterpart of the iOS app refresh: about every 15
 * minutes (when is up to Android) the app syncs for a few seconds and, if
 * rooms are unread, posts one "N rooms have new messages" notification.
 */
object BackgroundCheck {
    private const val WORK = "blabber-background-check"
    /** Seconds one run may sync. */
    const val SYNC_SECONDS = 15u

    fun schedule(context: Context) {
        val request = PeriodicWorkRequestBuilder<Worker>(15, TimeUnit.MINUTES)
            .setConstraints(Constraints.Builder().setRequiredNetworkType(NetworkType.CONNECTED).build())
            .build()
        WorkManager.getInstance(context).enqueueUniquePeriodicWork(WORK, ExistingPeriodicWorkPolicy.KEEP, request)
    }

    fun cancel(context: Context) {
        WorkManager.getInstance(context).cancelUniqueWork(WORK)
        Notifications.clearUnread(context)
    }

    class Worker(context: Context, params: WorkerParameters) : CoroutineWorker(context, params) {
        override suspend fun doWork(): Result {
            val service = BlabberApplication.instance.service
            val unread = withContext(Dispatchers.Main) { service.backgroundRefresh(SYNC_SECONDS) }
                ?: return Result.success()
            withContext(Dispatchers.Main) {
                if (unread.isNotEmpty() && !service.isForeground) Notifications.showUnread(applicationContext, unread.size)
            }
            return Result.success()
        }
    }
}

/**
 * The one identity allowed to log in without the user: its password in
 * preferences encrypted with a key from the Android Keystore, never backed up.
 */
object BackgroundCredentials {
    private const val NAME = "name"
    private const val PASSWORD = "password"

    private fun prefs(context: Context) = EncryptedSharedPreferences.create(
        context,
        "blabber-background",
        MasterKey.Builder(context).setKeyScheme(MasterKey.KeyScheme.AES256_GCM).build(),
        EncryptedSharedPreferences.PrefKeyEncryptionScheme.AES256_SIV,
        EncryptedSharedPreferences.PrefValueEncryptionScheme.AES256_GCM,
    )

    fun save(context: Context, name: String, password: String) {
        prefs(context).edit().putString(NAME, name).putString(PASSWORD, password).commit()
    }

    fun load(context: Context): Pair<String, String>? = runCatching {
        val p = prefs(context)
        val name = p.getString(NAME, null) ?: return null
        val password = p.getString(PASSWORD, null) ?: return null
        name to password
    }.getOrNull()

    fun storedName(context: Context): String? = runCatching { prefs(context).getString(NAME, null) }.getOrNull()

    fun delete(context: Context) {
        runCatching { prefs(context).edit().clear().commit() }
    }
}
