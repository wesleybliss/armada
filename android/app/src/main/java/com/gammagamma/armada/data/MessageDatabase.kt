package com.gammagamma.armada.data

import android.content.Context
import androidx.room.ColumnInfo
import androidx.room.Dao
import androidx.room.Database
import androidx.room.Entity
import androidx.room.Index
import androidx.room.Insert
import androidx.room.OnConflictStrategy
import androidx.room.PrimaryKey
import androidx.room.Query
import androidx.room.Room
import androidx.room.RoomDatabase
import androidx.room.Transaction
import com.gammagamma.armada.manager.MessageDirection
import com.gammagamma.armada.manager.MessageRecord
import com.gammagamma.armada.store.MessageStore
import com.gammagamma.armada.store.PERSISTENT_MAX_MESSAGES

@Entity(
    tableName = "messages",
    indices = [
        Index(value = ["id"], unique = true),
        Index(value = ["timestamp_ms", "seq"]),
        Index(value = ["device_id", "timestamp_ms", "seq"]),
    ],
)
data class MessageEntity(
    @PrimaryKey(autoGenerate = true)
    val seq: Long = 0,
    val id: String,
    @ColumnInfo(name = "device_id")
    val deviceId: String,
    val direction: String,
    val text: String,
    @ColumnInfo(name = "timestamp_ms")
    val timestampMs: Long,
) {
    fun toRecord(): MessageRecord = MessageRecord(
        id = id,
        deviceId = deviceId,
        direction = if (direction == "outgoing") MessageDirection.OUTGOING else MessageDirection.INCOMING,
        text = text,
        timestampMs = timestampMs,
    )

    companion object {
        fun fromRecord(rec: MessageRecord): MessageEntity = MessageEntity(
            id = rec.id,
            deviceId = rec.deviceId,
            direction = if (rec.direction == MessageDirection.OUTGOING) "outgoing" else "incoming",
            text = rec.text,
            timestampMs = rec.timestampMs,
        )
    }
}

@Dao
interface MessageDao {
    @Insert(onConflict = OnConflictStrategy.REPLACE)
    suspend fun insert(entity: MessageEntity)

    @Query(
        "DELETE FROM messages WHERE seq NOT IN " +
            "(SELECT seq FROM messages ORDER BY timestamp_ms DESC, seq DESC LIMIT :limit)",
    )
    suspend fun pruneToLimit(limit: Int)

    @Transaction
    suspend fun insertAndPrune(entity: MessageEntity, limit: Int) {
        insert(entity)
        pruneToLimit(limit)
    }

    @Query("SELECT * FROM messages ORDER BY timestamp_ms ASC, seq ASC")
    suspend fun getAll(): List<MessageEntity>

    @Query("SELECT * FROM messages WHERE device_id = :deviceId ORDER BY timestamp_ms ASC, seq ASC")
    suspend fun getByDevice(deviceId: String): List<MessageEntity>

    @Query("DELETE FROM messages")
    suspend fun deleteAll()
}

@Database(entities = [MessageEntity::class], version = 1, exportSchema = false)
abstract class ArmadaMessageDatabase : RoomDatabase() {
    abstract fun messageDao(): MessageDao

    companion object {
        fun open(context: Context): ArmadaMessageDatabase =
            Room.databaseBuilder(
                context.applicationContext,
                ArmadaMessageDatabase::class.java,
                "armada_messages.db",
            ).build()
    }
}

class RoomMessageStore(
    private val dao: MessageDao,
    private val maxMessages: Int = PERSISTENT_MAX_MESSAGES,
) : MessageStore {
    private val limit = maxMessages.coerceAtLeast(1)

    override suspend fun append(record: MessageRecord) {
        dao.insertAndPrune(MessageEntity.fromRecord(record), limit)
    }

    override suspend fun list(deviceId: String?): List<MessageRecord> {
        val rows = if (deviceId == null) dao.getAll() else dao.getByDevice(deviceId)
        return rows.map { it.toRecord() }
    }

    override suspend fun clear() {
        dao.deleteAll()
    }
}
