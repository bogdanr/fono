# ADR 0044 — Speak through Google Cast devices

- **Status:** Accepted
- **Date:** 2026-12-05
- **Amended:** 2026-12-06 — speech is sent as uncompressed FLAC (item 3), a
  speaker group plays through its own address (item 10), and items 13
  (volume), 14 (UPnP renderers) and 15 (ESPHome devices) are new.
- **Related:** [ADR 0022 — Binary size budget](0022-binary-size-budget.md),
  [ADR 0033 — TTS routing and voice distribution](0033-tts-routing-and-voice-distribution.md)

## Context

Users with Google Nest Hubs and Nest speakers want Fono to speak through
them, and to start speaking sooner than Home Assistant does on the same
devices. The binary budget (ADR 0022) allows only a marginal increase.

## Decision

1. **Fono is a Cast sender with no Cast library.** The protocol needs a TLS
   socket, one protobuf message type with JSON payloads, and mDNS. `rustls`,
   `serde_json` and `mdns-sd` are already linked; the protobuf message is
   encoded by hand (`fono-net-codec::protobuf`, shared with the ESPHome
   protocol later). No new crate.

2. **Google's Default Media Receiver, not an app of our own.** It runs on
   every Cast device with no registration. A custom receiver would start
   faster and could show captions and touch buttons, but each user would
   have to register it with Google ($5, device serial numbers, a reboot)
   unless the project publishes one. That is left for later and does not
   change anything here.

3. **Speech is a stream of unknown length, fetched by the device from a
   short-lived HTTP port on this computer.** It is served while the voice
   is still being synthesised. For Cast the stream is FLAC with nothing
   compressed: the samples sit in FLAC frames as they are ("verbatim"
   subframes), which takes a page of code and no encoder. FLAC and not WAV
   because a speaker group passes FLAC on to its members and does not pass
   on WAV (item 10). A Nest Hub is particular about one header field: with
   the sample rate left to the stream header (frame code `0000`) it plays
   the whole stream and then reports an error; with the rate spelled out in
   every frame it finishes cleanly (2026-12-06).

4. **Speech is sent at 88.2 kHz or more, in stereo.** A Nest Hub buffers
   about 240 KB of a stream that is still arriving before it plays the first
   sample, whatever the format; only the end of the stream starts it sooner.
   Measured on a Google Nest Hub on 2026-12-05, playback began after 234 to
   243 KB at 24 kHz mono, 48 kHz stereo and 96 kHz stereo alike. At 24 kHz
   mono that is 5 s of speech; at 96 kHz stereo it is 0.6 s. Samples are
   interpolated up by a whole factor, which costs nothing audible on these
   speakers and 384 KB/s on the LAN.

5. **One stream for sentences that follow closely.** A reply is synthesised
   sentence by sentence. A new `LOAD` per sentence would cost about 0.2 s of
   silence each, so the stream stays open while the device still has audio
   to play and the next sentence joins it.

6. **Behind the existing playback handle.** `AudioPlayback` gains
   `with_worker`, so a worker outside `fono-audio` can serve it. Callers
   keep calling `enqueue` / `push_stream` / `stop` / `is_idle` and do not
   know where the speech goes.

7. **The device is never interrupted, and speech is never lost.** If the
   device is running another app or playing other media, or cannot be
   reached, or does not fetch the audio, the same speech plays on this
   computer. After a failure Fono speaks locally for 60 s before trying the
   device again.

8. **The receiver is closed 30 s after the last speech.** Left alone, a Nest
   Hub kept the receiver on screen for more than 2 minutes. Keeping it for
   30 s makes a follow-up start in about 0.2 s; closing it then gives the
   screen back. A one-shot command (`fono speak stream`) exits before the
   30 s are up and leaves the closing to the device.

9. **One setting, and a volume.** `[tts.speak_on]` names the device; absent
   means this computer. The tray's "Speak on" menu and the settings page
   write it. Timeouts and the sample rate are not configurable. The volume
   is item 13.

10. **A speaker group plays through its own address, where Google keeps
    the rooms in sync.** Measured on two Google Nest Hubs in one group:
    - A WAV stream sent to the group played on the group's leader only.
      The other member loaded the player and stayed silent, for a chunked
      stream and for a plain WAV file with a length alike (2026-12-05).
    - A FLAC stream sent to the group played on the other member too, all
      of it from the first sound, in every run (2026-12-06). Hence item 3.
    - Cast to each member separately, both played all of the speech with
      their "playing" reports 53 to 61 ms apart, and the user heard the
      two rooms as an echo.

    Starting the group stops whatever a member is playing on its own. So
    before it starts an idle group, Fono asks each member what it is doing.
    If one is busy, Fono leaves the group alone and casts to the free
    members one by one; the audio is then held back until every one of them
    has asked for it, for at most 2 s, and the rooms are tens of
    milliseconds apart. The same happens when the group's address does not
    answer. Speech falls back to this computer only when no member can
    play. The daemon stores the members' addresses in
    `[tts.speak_on].members` and asks the group again every 5 minutes.

    The group is slower to start than a single device: see Measurements.

11. **A fault is shown, not only logged.** When speech falls back to this
    computer because of a fault (not because the device was busy), Fono
    shows a desktop notification with the reason.

12. **A full-duplex live conversation always plays on this computer.** Its
    microphone is open while the reply plays; a network speaker starts too
    late and its sound cannot be cancelled from the microphone.

13. **A volume for speech.** `[tts].speak_on_volume` is a percentage. Fono
    sets the device (or group) to it before a stream of speech and puts the
    previous volume back when the stream ends, unless someone changed the
    volume meanwhile. Unset, the volume is left alone. It is one value for
    whichever speaker is chosen, so it survives switching between a speaker
    and this computer. If Fono is killed while speaking, the device keeps
    the speech volume.

14. **UPnP media renderers too.** AV receivers and other DLNA devices are
    found with SSDP and driven over SOAP: `SetAVTransportURI` and `Play` on
    the same kind of audio URL, `GetTransportInfo` polled every 300 ms to
    learn when playback starts and ends, `RenderingControl` for the volume.
    HTTP and the little XML involved are written by hand; a general HTTP
    client would follow the system proxy settings. The stream is WAV at
    44.1 or 48 kHz, which every renderer plays. Measured on a Denon
    AVR-X1600H on 2026-12-06:
    - Switched on, it reported playing 0.6 to 2.7 s after the request.
    - In standby it woke up, dropped the first request and sat stopped, so
      Fono tells a renderer again every 2 s until it plays. Speech started
      9.6 s after the request. A volume set while it slept was not applied,
      so the volume is set again with each retry.
    - It stays switched on, on its network input, afterwards. A renderer
      does not say that it is busy with another input (a TV on HDMI), so
      Fono cannot avoid interrupting that.

15. **ESPHome devices, over their native API.** Fono connects to the
    device itself, not through Home Assistant, and tells its media player
    to play the audio URL as an announcement. The API is encrypted with
    `Noise_NNpsk0_25519_ChaChaPoly_SHA256`, keyed by the device's API key.
    The handshake is about 150 lines on `ring`, which the binary already
    holds for TLS; no Noise library is added. Measured on an ESP32-S3 voice
    satellite (ESPHome 2026.9.1) on 2026-12-06:
    - Connect with handshake 0.37 s; finding the media player and its state
      0.2 to 0.3 s more; "playing" reported 0.4 to 0.5 s after the command.
    - The stream is the uncompressed FLAC of item 3 in mono at 44.1 or
      48 kHz, the format the satellite asks for. At 96 kHz stereo its wake
      word engine ran out of buffer.
    - The media player needs no claim on the device. The microphone does:
      the voice assistant accepts one API client, the first to subscribe,
      and refused Fono while Home Assistant held it.

    **Listening** goes through the satellite too, without subscribing. Fono
    sends `VoiceAssistantAnnounceRequest` with `start_conversation` and a
    0.1 s clip of silence; the satellite plays it, opens its microphone and
    streams 16 kHz audio to Fono, which ends the run when the speaker
    stops. Stock ESPHome drops that request from a client that is not
    subscribed. A change of about 40 lines, proposed upstream and not
    merged, lets such a client stand in for the subscribed one until the
    satellite is idle again; it is kept at
    `bogdanr/esphome@voice-assistant-announce-from-any-client`. Measured on
    the same satellite with that change, 2026-12-06: microphone open 1.9 s
    after the request; a second client is refused while one is listening;
    when the listening client drops out the satellite returns to idle; Home
    Assistant stays the subscribed client throughout and its own
    announcement still plays. On firmware without the change Fono gets no
    answer, listens on this computer, and does not ask that satellite again
    for 10 minutes.

    Rejected: making Home Assistant let go by reloading its config entry
    for the device, and reloading it again afterwards. It works, but the
    device's entities go unavailable twice per question and Home Assistant
    loses the satellite if Fono dies in between.

    A device does not announce what it is, so "Speak on" lists the ESPHome
    devices Fono has an API key for. The key lives in the secrets file as
    `ESPHOME_<NAME>_KEY` and is entered on the settings page. Devices
    without API encryption are not supported.

## Measurements

Google Nest Hub, Wi-Fi, 2026-12-05, cloud voice (Gemini):

| | Time |
|---|---|
| TCP + TLS connect | 30 ms |
| Receiver already loaded: request to "playing" | about 0.2 s |
| Receiver not loaded: request to "playing" | 1.4 to 2.8 s |

Speaker group of two Nest Hubs through the group's address, 2026-12-06:

| | Time |
|---|---|
| Receiver already loaded: request to sound on the second member | 0.9 s |
| The same, with audio arriving at only twice real time | 2.2 s |
| Receiver not loaded: request to sound on the second member | about 5 s |

A group buffers more before it starts than one device does, and it waits
for audio by the second, not by the byte: a voice that is synthesised
slowly starts later.

"Playing" is the device's own status report. A microphone next to the Hub
heard the sound start later than that report, by roughly half a second; the
gap was not measured precisely.

## Security

- **The Cast certificate is not verified.** A Cast device signs its own
  certificate and replaces it regularly; there is no authority to check it
  against and no stable key to pin. Google's apps prove a device genuine
  with a challenge that needs Google's device keys. Other senders, Home
  Assistant included, skip it, and so does Fono. The connection is private
  against passive listeners but a device on the LAN could impersonate the
  speaker and receive the speech.
- **An ESPHome device is authenticated by its API key.** Both sides prove
  they hold it during the handshake, and the commands are encrypted. The
  audio itself still travels unencrypted, like for the other speakers.
- **The audio port is open to the LAN for the length of one stream.** It
  binds to the interface that reaches the device, on a random port, and
  serves one path that contains a 128-bit random token. Anything else gets
  a 404. Speech travels over the LAN unencrypted, as Cast media does.

## Consequences

- Hub microphones stay out of reach: Cast apps cannot open them. Listening
  needs another microphone (this computer, or a voice satellite).
- A firewall that blocks inbound connections to this computer stops the
  device fetching audio. Fono notices after 6 s and speaks locally.
- Only the Nest Hub and one Denon AV receiver have been measured. Other
  devices may buffer differently.
- That the rooms of a group are in step rests on Google's group playback.
  It was not measured: the one microphone available stood next to one
  member.
- When a member of a group is busy, the free members are a few tens of
  milliseconds apart. Where two of them are within earshot of each other a
  slight doubling may be heard.
