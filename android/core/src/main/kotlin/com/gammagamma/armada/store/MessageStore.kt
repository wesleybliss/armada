package com.gammagamma.armada.store

import com.gammagamma.armada.manager.MessageRecord
import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable

const val EPHEMERAL_MAX_MESSAGES = 200
const val PERSISTENT_MAX_MESSAGES = 1000

@Serializable
enum class MessageStorageMode {
    @SerialName("ephemeral")
    EPHEMERAL,

    @SerialName("database")
    DATABASE,
}

interface MessageStore {
    suspend fun append(record: MessageRecord)
    suspend fun list(deviceId: String? = null): List<MessageRecord>
    suspend fun clear()
}

class InMemoryMessageStore(
    private val maxMessages: Int = EPHEMERAL_MAX_MESSAGES,
    initial: List<MessageRecord> = emptyList(),
) : MessageStore {
    private val limit = maxMessages.coerceAtLeast(1)
    private val lock = Any()
    private val records = ArrayDeque<MessageRecord>()

    init {
        synchronized(lock) {
            for (rec in initial) {
                records.addLast(rec)
                while (records.size > limit) records.removeFirst()
            }
        }
    }

    override suspend fun append(record: MessageRecord) {
        synchronized(lock) {
            records.removeAll { it.id == record.id }
            records.addLast(record)
            while (records.size > limit) records.removeFirst()
        }
    }

    override suspend fun list(deviceId: String?): List<MessageRecord> = synchronized(lock) {
        if (deviceId == null) records.toList() else records.filter { it.deviceId == deviceId }
    }

    override suspend fun clear() {
        synchronized(lock) {
            records.clear()
        }
    }
}
