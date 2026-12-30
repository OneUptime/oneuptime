package com.oneuptime.unifiedpush

import android.os.Bundle
import org.json.JSONObject
import java.util.UUID

/** The channel of everything that is not a critical page (src/notifications/channels.ts). */
internal const val ORDINARY_CHANNEL = "oncall_high"

/** A push in the form Google's push service delivers one of Expo's, which is what page-alarm draws. */
internal fun push(
  title: String,
  text: String,
  id: String = UUID.randomUUID().toString(),
  channelId: String = ORDINARY_CHANNEL,
  categoryId: String? = null,
  data: JSONObject = JSONObject()
) = Bundle().apply {
  putString("google.message_id", id)
  putLong("google.sent_time", System.currentTimeMillis())
  putString("google.delivered_priority", "high")
  putString("title", title)
  putString("message", text)
  putString("channelId", channelId)
  putString("categoryId", categoryId)
  putString("body", data.toString())
}

/**
 * The page in [message], the JSON the server encrypted for this phone (build_unified_push_message_json in
 * rust/crates/ou-notifications).
 */
internal fun readPage(message: String): Bundle {
  val page = JSONObject(message)
  val data = page.optJSONObject("data") ?: JSONObject()

  // A server up to 19.1.0 has the address outside the data, and names no channel.
  if (page.has("url")) {
    data.put("url", page.getString("url"))
  }

  return push(
    title = page.getString("title"),
    text = page.getString("body"),
    channelId = page.optString("channelId", ORDINARY_CHANNEL),
    categoryId = page.optString("categoryId").ifEmpty { null },
    data = data
  )
}
