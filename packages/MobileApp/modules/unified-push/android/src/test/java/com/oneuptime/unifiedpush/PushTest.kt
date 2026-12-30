package com.oneuptime.unifiedpush

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/** From what the server sends to the push that Expo knows. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35])
class PushTest {
  @Test
  fun aPageKeepsItsChannelItsActionsAndItsData() {
    val push = readPage(
      """{
        "title": "Checkout is down", "body": "Acknowledge or escalate.",
        "data": {"entityType": "incident", "entityId": "7"},
        "channelId": "oncall_critical_siren", "categoryId": "ON_CALL_PAGE"
      }"""
    )

    assertEquals("Checkout is down", push.getString("title"))
    assertEquals("Acknowledge or escalate.", push.getString("message"))
    assertEquals("""{"entityType":"incident","entityId":"7"}""", push.getString("body"))
    assertEquals("oncall_critical_siren", push.getString("channelId"))
    assertEquals("ON_CALL_PAGE", push.getString("categoryId"))
  }

  @Test
  fun aPageOfAServerThatSaysLessIsAnOrdinaryOne() {
    val push = readPage(
      """{
        "title": "Checkout is down", "body": "Incident 7", "data": {"entityType": "incident"},
        "icon": "/icon.png", "tag": "Checkout is down", "requireInteraction": true, "url": "https://example.com/7"
      }"""
    )

    assertEquals("""{"entityType":"incident","url":"https:\/\/example.com\/7"}""", push.getString("body"))
    assertEquals("oncall_high", push.getString("channelId"))
    assertNull(push.getString("categoryId"))
  }
}
