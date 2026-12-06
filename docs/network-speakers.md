# Speak through a network speaker

Fono can play its voice on a Google Nest Hub, Nest speaker, Chromecast or
speaker group, on a UPnP (DLNA) device such as an AV receiver, or on an
ESPHome voice satellite, instead of this computer. Agent speech (`fono.speak` and the
other voice tools), assistant replies and `fono speak stream` all follow the
choice.

## Choose where Fono speaks

Fono finds Cast and UPnP devices on your network by itself. An ESPHome
device has to be [added with its key](#esphome-devices) first. Pick one in either place:

- **Tray:** *Speak on* → the device. Fono says a short line there so you
  hear the change. *This computer* switches back.
- **Settings page:** *Voice* → *Speak on*.

The menu appears once at least one device has been found. `fono discover`
lists what Fono sees.

The choice is stored as:

```toml
[tts.speak_on]
kind = "cast"
name = "Kitchen display"
id = "8e04d56bcccfecb875228ffd6a2b340f"
address = "192.168.0.111:8009"
```

Remove the section to speak on this computer. Fono follows the device by
its `id` if your router gives it a new address.

## Volume

Choose how loud Fono speaks on the network speaker: *the speaker's own*
volume, 30 %, 50 % or 70 %.

- **Tray:** *Speak on* → *Speaker volume*.
- **Settings page:** *Voice* → *Speaker volume*.

Fono sets that volume when it starts speaking and gives the speaker its own
volume back when it stops, so your music volume is not changed. Any other
percentage can be set in the config:

```toml
[tts]
speak_on_volume = 40        # percent
```

## Speaker groups

A speaker group from the Google Home app appears in the list under its own
name. Fono plays through the group, so Google keeps the rooms in sync, as
it does for music.

- A group takes longer to start than one device: about 1 second when Fono
  spoke there in the last 30 seconds, about 5 seconds otherwise.
- If one member is playing something of its own, Fono does not start the
  group, because that would stop it. It speaks on the free members
  instead. The rooms are then slightly out of step, which can be heard as
  an echo where two of them are within earshot.
- The group holds the devices Google reports for it. If a room is missing,
  check the group in the Google Home app.

Fono adds the group's devices to the config as `members = [...]` and keeps
the list up to date.

## UPnP devices

AV receivers, network speakers and TVs that are UPnP media renderers appear
in the same list. Chosen, the entry looks like this:

```toml
[tts.speak_on]
kind = "upnp"
name = "Home Theater"
id = "uuid:5f9ec1b3-ed59-1900-4530-0005cdf8e9e4"
address = "http://192.168.0.30:60006/upnp/desc/aios_device/aios_device.xml"
```

- **Standby.** A receiver in standby is woken up, which takes its time:
  about 10 seconds on a Denon AVR. Fono waits up to 15 seconds, then
  speaks on this computer.
- **It stays on.** After speaking, the receiver stays switched on and on
  its network input. Fono does not switch it back.
- **Other inputs.** Fono leaves a receiver alone while it plays network
  audio. It cannot tell that the receiver is playing a TV or another
  input, and will switch it to Fono's speech.

## ESPHome devices

A voice satellite, or any other ESPHome device with a media player, can be
a speaker. Fono talks to it directly over ESPHome's own API, not through
Home Assistant, and needs the device's API encryption key for that.

1. Find the key in the device's YAML: `api:` → `encryption:` → `key:`.
2. *Settings page* → *Voice* → *ESPHome satellite*: press *Set key…* and
   paste it. With several candidates, choose the device first.
3. The device now appears under *Speak on*, in the tray and on the page.

Speech starts about 1 second after the request. It plays as an
announcement, the way the device plays announcements from Home Assistant.

- An ESPHome device does not say whether it has a speaker. The page lists
  the ones built on an ESP32-S3 or ESP32-P4, the chips voice satellites
  use. For a device on another chip, add its key to the secrets file by
  hand under the name below; it then appears under *Speak on* too.
- Only devices with API encryption are supported, which is what ESPHome
  sets up by default.
- The key is stored in Fono's secrets file as `ESPHOME_<NAME>_KEY`, with
  the device's name in capitals.

### Listening through the satellite

When Fono speaks on a voice satellite and then needs your answer (an agent
in conversation mode asking a question), it listens through the satellite's
microphone and not this computer's. The satellite shows that it is
listening; this computer shows no recording panel.

This needs firmware that lets a second program borrow the satellite:
stock ESPHome gives the microphone to one program only, which is usually
Home Assistant. The change is proposed for ESPHome
([esphome#23854](https://github.com/esphome/esphome/pull/23854)) and not
part of it yet.
Until your satellite has it, or whenever the satellite is busy with
Home Assistant, Fono listens on this computer as before. To build it into
your own firmware, add to the device's YAML:

```yaml
external_components:
  - source: github://bogdanr/esphome@voice-assistant-announce-from-any-client-2026.11.2
    components: [api, voice_assistant]
    refresh: 0s
```

- Home Assistant keeps the satellite: its wake word and announcements work
  as before. A wake word spoken while Fono is listening is ignored.
- The microphone opens about 2 seconds after Fono finishes speaking. Wait
  for the satellite to show that it is listening.
- On firmware without the change, Fono waits 5 seconds for the satellite
  the first time, then uses this computer for the next 10 minutes without
  asking again.

## What to expect

- **Start-up time.** The first sentence takes about 1.5 to 3 seconds: the
  Hub has to load Google's media player. For the next 30 seconds a follow-up
  starts in about 0.2 seconds. After that Fono closes the player and the Hub
  shows its own screen again.
- **Fono does not interrupt.** If the device is playing music, video or
  another cast, Fono speaks on this computer instead.
- **Speech is not lost.** If the device is off, unreachable or cannot fetch
  the audio, the same speech plays on this computer and a desktop
  notification says why.
- **Volume** is the device's own media volume unless you set one; see
  [Volume](#volume).
- **Hands-free live conversation** always plays on this computer.

## It speaks on the computer and not on the device

A desktop notification names the reason when it is a fault. A busy device
is not a fault and shows no notification; run the daemon with `-v` and look
for lines from `fono::speaker` to see those. The usual reasons:

- *is playing …*: the device was busy, which is by design.
- *did not fetch the audio from this computer*: the device could not connect
  back. It fetches the speech over HTTP from a random port on this computer,
  so a firewall must allow inbound connections from the device.
- *no answer within 2000 ms*: the device is off or its address changed and
  it has not announced the new one yet.

## Microphones

A Nest Hub's microphones are not available to other software; Google's
Cast platform does not expose them. Fono listens with this computer's
microphone.

## Privacy

The synthesised speech goes from this computer to the device over your
network. Nothing goes to Google's servers from Fono; the device itself
loads Google's media player as it does for any cast. See
[ADR 0044](decisions/0044-speak-through-cast-devices.md) for the security
details.
