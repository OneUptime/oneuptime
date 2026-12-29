package com.oneuptime.pagealarm

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** What a critical page plays on, and whether it is heard, on every phone the rules tell apart. */
class AlarmRulesTest {
  private val pixel = PhoneState(
    notificationsOn = true,
    ringer = RingerMode.SOUND,
    doNotDisturb = DoNotDisturb.OFF,
    alarmsAllowed = true,
    alarmVolume = 6,
    notificationVolume = 5,
    isSamsung = false
  )
  private val samsung = pixel.copy(isSamsung = true)
  private val channel = ChannelState(
    isOn = true,
    makesSound = true,
    playsMissingSystemSound = false,
    bypassesDoNotDisturb = true
  )

  // Which channel a push's page goes to

  @Test
  fun everySoundTheServerNamesHasItsOwnAlarmChannel() {
    val channels = mapOf(
      "oncall_critical" to "oncall_alarm",
      "oncall_critical_klaxon" to "oncall_alarm_klaxon",
      "oncall_critical_siren" to "oncall_alarm_siren",
      "oncall_critical_digital" to "oncall_alarm_digital",
      "oncall_critical_smoke_alarm" to "oncall_alarm_smoke_alarm",
      "oncall_critical_rising" to "oncall_alarm_rising"
    )

    channels.forEach { (named, played) -> assertEquals(played, alarmSoundFor(named)?.alarmChannelId) }
    assertEquals(channels.size, ALARM_SOUNDS.size)
  }

  @Test
  fun aSoundOfANewerServerPlaysTheSystemDefaultRatherThanOnNoChannel() {
    assertEquals("oncall_alarm", alarmSoundFor("oncall_critical_foghorn")?.alarmChannelId)
    assertEquals("oncall_alarm", alarmSoundFor("oncall_critical_")?.alarmChannelId)
  }

  @Test
  fun otherPushesAreNotAlarms() {
    listOf(null, "", "oncall_high", "oncall_normal", "oncall_low", "oncall_criticality", "oncall_alarm").forEach {
      assertNull("$it", alarmSoundFor(it))
    }
  }

  // The sound a person gave the channel before this one

  private fun keeps(sound: String?, canOpen: Boolean) = keepsSound(sound, "com.oneuptime.oncall") { canOpen }

  @Test
  fun aSoundThePersonChoseIsKept() {
    assertTrue("none", keeps(null, canOpen = false))
    assertTrue(keeps("content://media/internal/audio/media/217?title=Cesium&canonical=1", canOpen = true))
    // The phone's own alarm sound and ringtone: Android lets no app open them, and plays them for every one.
    assertTrue(keeps("content://settings/system/alarm_alert", canOpen = false))
    assertTrue(keeps("content://settings/system/ringtone", canOpen = false))
  }

  @Test
  fun aFileTheAppMayNoLongerOpenIsNotKept() {
    assertFalse(keeps("content://media/external/audio/media/13", canOpen = false))
  }

  @Test
  fun theSoundTheAppHadGivenTheChannelIsNotAChoice() {
    assertFalse(keeps("content://settings/system/notification_sound", canOpen = true))
    assertFalse(keeps("android.resource://com.oneuptime.oncall/raw/oneuptime_siren", canOpen = true))
  }

  @Test
  fun noTwoChannelsShareAnIdAndNoneOfThisPhonesIsReadAsAServersName() {
    val ids = ALARM_SOUNDS.flatMap { listOf(it.criticalChannelId, it.alarmChannelId, it.ringerChannelId) }

    assertEquals(ids.size, ids.toSet().size)
    ALARM_SOUNDS.forEach {
      assertNull(alarmSoundFor(it.alarmChannelId))
      assertNull(alarmSoundFor(it.ringerChannelId))
    }
  }

  // An Android phone rings as an alarm whatever its sound mode

  @Test
  fun anAlarmRingsOnSoundVibrateAndMute() {
    RingerMode.entries.forEach {
      val phone = pixel.copy(ringer = it)

      assertNull("$it", heldBackBy(phone, channel))
      assertTrue("$it", ringsAsAlarm(phone, channel))
    }
  }

  @Test
  fun anAlarmRingsThroughDoNotDisturbEvenWithoutAccessToIt() {
    val noAccess = channel.copy(bypassesDoNotDisturb = false)

    listOf(DoNotDisturb.PRIORITY, DoNotDisturb.ALARMS_ONLY).forEach {
      RingerMode.entries.forEach { ringer ->
        assertNull("$it $ringer", heldBackBy(pixel.copy(doNotDisturb = it, ringer = ringer), noAccess))
      }
    }
  }

  @Test
  fun nothingRingsInTotalSilence() {
    val phone = pixel.copy(doNotDisturb = DoNotDisturb.TOTAL_SILENCE)

    assertEquals(HeldBackBy.TOTAL_SILENCE, heldBackBy(phone, channel))
    assertTrue(ringsAsAlarm(phone, channel))
  }

  // Do Not Disturb with alarms turned off

  @Test
  fun whereDoNotDisturbSilencesAlarmsThePageGoesOutAsANotificationThatMayInterrupt() {
    val phone = pixel.copy(doNotDisturb = DoNotDisturb.PRIORITY, alarmsAllowed = false)

    assertFalse(ringsAsAlarm(phone, channel))
    // Heard for now, and silent once the phone is: the person is told.
    assertEquals(HeldBackBy.ALARMS_SILENCED, heldBackBy(phone, channel))
  }

  @Test
  fun unlessThatIsNotHeardEither() {
    val phone = pixel.copy(doNotDisturb = DoNotDisturb.PRIORITY, alarmsAllowed = false)

    listOf(
      phone.copy(ringer = RingerMode.MUTE) to channel,
      phone.copy(ringer = RingerMode.VIBRATE) to channel,
      phone.copy(notificationVolume = 0) to channel,
      phone to channel.copy(bypassesDoNotDisturb = false)
    ).forEach { (phone, channel) ->
      assertTrue(ringsAsAlarm(phone, channel))
      assertEquals(HeldBackBy.ALARMS_SILENCED, heldBackBy(phone, channel))
    }
  }

  // The alarm volume

  @Test
  fun withTheAlarmVolumeAtZeroThePageGoesOutAtTheNotificationVolume() {
    val phone = pixel.copy(alarmVolume = 0)

    assertFalse(ringsAsAlarm(phone, channel))
    assertEquals(HeldBackBy.ALARM_VOLUME, heldBackBy(phone, channel))
  }

  @Test
  fun unlessThatIsZeroOrSilencedToo() {
    val phone = pixel.copy(alarmVolume = 0)

    listOf(
      phone.copy(ringer = RingerMode.MUTE),
      phone.copy(notificationVolume = 0),
      phone.copy(doNotDisturb = DoNotDisturb.ALARMS_ONLY)
    ).forEach {
      assertTrue(ringsAsAlarm(it, channel))
      assertEquals(HeldBackBy.ALARM_VOLUME, heldBackBy(it, channel))
    }
  }

  // Samsung

  @Test
  fun aSamsungPhoneRingsOnlyOnSound() {
    assertNull(heldBackBy(samsung, channel))
    assertEquals(HeldBackBy.SAMSUNG_MUTE, heldBackBy(samsung.copy(ringer = RingerMode.MUTE), channel))
    assertEquals(HeldBackBy.SAMSUNG_VIBRATE, heldBackBy(samsung.copy(ringer = RingerMode.VIBRATE), channel))
  }

  @Test
  fun aSamsungPhoneOnMuteWithDoNotDisturbIsToldAboutMuteFirst() {
    // The reporter's phone in #21022: Mute, and a Mode with Do not disturb.
    val phone = samsung.copy(ringer = RingerMode.MUTE, doNotDisturb = DoNotDisturb.PRIORITY)

    assertEquals(HeldBackBy.SAMSUNG_MUTE, heldBackBy(phone, channel))
    assertEquals(HeldBackBy.SAMSUNG_MUTE, heldBackBy(phone.copy(alarmsAllowed = false), channel))
  }

  @Test
  fun aSamsungPhoneOnSoundRingsThroughDoNotDisturb() {
    assertNull(heldBackBy(samsung.copy(doNotDisturb = DoNotDisturb.PRIORITY), channel))
  }

  @Test
  fun aPageOnAMutedSamsungIsStillAnAlarm() {
    // It makes no sound either way, and as an alarm Do Not Disturb at least shows it.
    assertTrue(ringsAsAlarm(samsung.copy(ringer = RingerMode.MUTE), channel))
  }

  // What the person turned off comes before what the phone does

  @Test
  fun theNearestReasonIsNamedFirst() {
    val silenced = samsung.copy(ringer = RingerMode.MUTE, doNotDisturb = DoNotDisturb.TOTAL_SILENCE, alarmVolume = 0)

    assertEquals(
      HeldBackBy.NOTIFICATIONS_OFF,
      heldBackBy(silenced.copy(notificationsOn = false), channel.copy(isOn = false))
    )
    assertEquals(HeldBackBy.CHANNEL_OFF, heldBackBy(silenced, channel.copy(isOn = false, makesSound = false)))
    assertEquals(
      HeldBackBy.NO_SYSTEM_SOUND,
      heldBackBy(silenced, channel.copy(makesSound = false, playsMissingSystemSound = true))
    )
    assertEquals(HeldBackBy.CHANNEL_SILENT, heldBackBy(silenced, channel.copy(makesSound = false)))
    assertEquals(HeldBackBy.TOTAL_SILENCE, heldBackBy(silenced, channel))
  }

  @Test
  fun aChannelThePersonSilencedIsNotWorkedAround() {
    val silent = channel.copy(makesSound = false)

    assertEquals(HeldBackBy.CHANNEL_SILENT, heldBackBy(pixel, silent))
    assertTrue(ringsAsAlarm(pixel, silent))
  }
}
