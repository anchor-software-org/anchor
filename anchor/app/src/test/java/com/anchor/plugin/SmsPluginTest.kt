package com.anchor.plugin

import android.app.Application
import android.content.ContentProvider
import android.content.ContentValues
import android.content.Context
import android.database.Cursor
import android.database.MatrixCursor
import android.database.sqlite.SQLiteDatabase
import android.net.Uri
import android.provider.ContactsContract
import androidx.test.platform.app.InstrumentationRegistry
import com.anchor.core.MessageBroker
import kotlin.random.Random
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.Robolectric
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = Application::class)
class SmsPluginTest {
    private val context: Context = InstrumentationRegistry.getInstrumentation().targetContext
    private val sms = Robolectric.buildContentProvider(FakeMessages::class.java).create("sms").get()
    private val mms = Robolectric.buildContentProvider(FakeMessages::class.java).create("mms").get()
    private val contacts = Robolectric.buildContentProvider(FakeContacts::class.java)
        .create(ContactsContract.AUTHORITY).get()
    private val plugin = SmsPlugin(MessageBroker(), context)

    private data class Message(val id: Long, val thread: Long, val seconds: Long, val mms: Boolean)

    private fun fill(messages: List<Message>) {
        sms.db.delete("messages", null, null)
        mms.db.delete("messages", null, null)
        for (message in messages) {
            (if (message.mms) mms else sms).db.insert("messages", null, ContentValues().apply {
                put("_id", message.id)
                put("thread_id", message.thread)
                put("date", if (message.mms) message.seconds else message.seconds * 1000)
                put("address", "+1555${message.thread % 7}")
                put("body", "message ${message.id}")
            })
        }
    }

    @Test
    fun theNewestMessageOfEveryConversationIsListed() {
        for (seed in 1..60) {
            val random = Random(seed)
            // Few different dates, so that many messages tie.
            val messages = (1L..random.nextLong(1, 200)).map {
                Message(it, random.nextLong(1, 40), random.nextLong(1, 30), random.nextInt(4) == 0)
            }.shuffled(random)
            fill(messages)

            val listed = plugin.latestMessages().associate { it.getLong("thread_id") to it.getLong("_id") }

            // A picture message wins a tie with a text.
            val newest = compareBy<Message> { it.seconds }.thenBy { it.mms }.thenBy { it.id }
            assertEquals("seed $seed", messages.groupBy { it.thread }.mapValues { it.value.maxWith(newest).id }, listed)
        }
    }

    @Test
    fun moreConversationsDoNotTakeMoreQueries() {
        fill((1L..20).map { Message(it, it, it, mms = false) })
        val few = queries { assertEquals(20, plugin.latestMessages().size) }
        fill((1L..400).map { Message(it, it, it, mms = false) })
        val many = queries { assertEquals(400, plugin.latestMessages().size) }
        assertEquals(few, many)
    }

    @Test
    fun eachContactIsLookedUpOnce() {
        fill((1L..400).map { Message(it, it, it, mms = false) })
        plugin.latestMessages()
        // Seven addresses, each for a name and a photo.
        assertTrue("${contacts.queries} lookups", contacts.queries <= 14)
    }

    private fun queries(run: () -> Unit): Int {
        val before = sms.queries + mms.queries
        run()
        return sms.queries + mms.queries - before
    }
}

class FakeMessages : ContentProvider() {
    val db: SQLiteDatabase = SQLiteDatabase.create(null)
    var queries = 0

    override fun onCreate(): Boolean {
        db.execSQL(
            "CREATE TABLE messages (_id INTEGER PRIMARY KEY, thread_id INTEGER, date INTEGER, address TEXT, body TEXT, " +
                "type INTEGER DEFAULT 1, msg_box INTEGER DEFAULT 1, read INTEGER DEFAULT 1, sub_id INTEGER DEFAULT 1)",
        )
        return true
    }

    override fun query(
        uri: Uri, projection: Array<String>?, selection: String?, args: Array<String>?, order: String?,
    ): Cursor {
        queries++
        // A picture message's parts and addresses.
        if (uri.pathSegments.isNotEmpty()) return MatrixCursor(projection)
        return db.query("messages", projection, selection, args, null, null, order)
    }

    override fun getType(uri: Uri): String? = null
    override fun insert(uri: Uri, values: ContentValues?): Uri? = null
    override fun update(uri: Uri, values: ContentValues?, where: String?, args: Array<String>?) = 0
    override fun delete(uri: Uri, where: String?, args: Array<String>?) = 0
}

class FakeContacts : ContentProvider() {
    var queries = 0

    override fun query(
        uri: Uri, projection: Array<String>?, selection: String?, args: Array<String>?, order: String?,
    ): Cursor {
        queries++
        return MatrixCursor(projection)
    }

    override fun onCreate() = true
    override fun getType(uri: Uri): String? = null
    override fun insert(uri: Uri, values: ContentValues?): Uri? = null
    override fun update(uri: Uri, values: ContentValues?, where: String?, args: Array<String>?) = 0
    override fun delete(uri: Uri, where: String?, args: Array<String>?) = 0
}
