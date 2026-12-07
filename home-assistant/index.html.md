<!-- https://fono.page/home-assistant/ -->

> Fono gives Home Assistant local speech-to-text, voices, a wake word and a conversation agent that controls your devices, over Wyoming. Free and open source.

# A local voice assistant for Home Assistant.

The Fono app gives Home Assistant speech-to-text, natural voices, a wake word and a conversation agent that controls the devices you choose. **Out of the box it runs on your own machine, and nothing leaves your network.**

[Add to Home Assistant](https://my.home-assistant.io/redirect/supervisor_add_addon_repository/?repository_url=https%3A%2F%2Fgithub.com%2Fbogdanr%2Ffono-hassio) [App source on GitHub](https://github.com/bogdanr/fono-hassio)

- Home Assistant OS and Supervised
- Docker image for Container and Core
- amd64 and ARM64
- GPL-3.0, no account

## How to set it up

1. **Add the repository and install** — Use the button above, or go to Settings → Apps → App store, open the ⋮ menu, choose Repositories and add `https://github.com/bogdanr/fono-hassio`. Install Fono and start it.
2. **Add the device it finds** — Home Assistant finds Fono on its own. Under Settings → Devices & services, click Add on the Fono card.
3. **Pick Fono in a voice assistant** — In Settings → Voice assistants, open a voice assistant and choose Fono for speech-to-text, text-to-speech, the conversation agent, or all three.

Home Assistant lists the app as experimental. It turns on automatic updates when it first starts, and a new app version follows each Fono release.

## What Fono adds to Home Assistant

Fono talks to Home Assistant over the Wyoming protocol, which Home Assistant supports without anything extra to install. **Use all of it, or only the parts you want.**

| Part | What Fono does |
|---|---|
| Speech-to-text | **Whisper**, on the Home Assistant machine. On first start Fono asks Home Assistant which languages your voice assistants use. |
| Text-to-speech | **Supertonic**, a local voice that speaks 31 languages. Fono starts speaking while the reply is still being written: on a Home Assistant box, the first audio of an 18-second reply came after 0.7 seconds. |
| Wake word | Detected by Fono, so the microphone audio stays on the Fono machine. Fono's own “Hey Fono” model isn't published yet; until it is, the phrase is “Hey Jarvis”, a community openWakeWord model. |
| Conversation agent | Answers with Fono's assistant and controls the devices you expose to Assist. Choose its model in the Fono panel: a local model, or a cloud provider. |

Fono's settings open in Home Assistant's sidebar. To use a cloud service for faster answers or other voices, paste its API key in the Fono panel; Fono works out which provider it belongs to and sets itself up. Groq and Gemini both have free plans. Port 11434 offers an OpenAI- and Ollama-compatible API, so other apps on your network can use the same models with a key you create in the panel.

## Control your home by voice

On first start the app sets up Home Assistant's Model Context Protocol Server integration, so the conversation agent knows your areas and devices. **It can use only the devices you've shared with Assist.**

### Only what you expose

Choose the devices under Settings → Voice assistants → Expose. The agent can't see or touch anything else.

### Repeated commands get faster

Once the same words have worked twice, Fono runs the command directly, in milliseconds instead of seconds. A command with an amount, such as “two degrees warmer”, is never learned, and one bad run sends a phrase back to the model.

### It checks before it says done

Home Assistant answers the same way even when a command matched nothing, so Fono reads what was actually switched and tells you when a command didn't work.

### Simple commands can stay in Home Assistant

With Prefer handling commands locally turned on, Home Assistant handles commands like “turn on the kitchen light” itself and passes everything else to Fono.

The names of your areas and devices are never sent with a speech-to-text request. With a local model they stay on your machine; with a cloud model for the agent, they go to that provider with each command.

## Hear Fono on the speakers in your home

When Fono runs on your computer, its assistant replies and coding-agent updates can play on a speaker elsewhere in the house. **Pick one under Speak on, in the tray or on the settings page.**

### Cast devices and speaker groups

A Google Nest Hub, Nest speaker, Chromecast, or a speaker group from the Google Home app. On a Hub the first sentence takes about 1.5 to 3 seconds; a follow-up within 30 seconds starts in about 0.2 seconds.

### AV receivers and other UPnP devices

UPnP (DLNA) renderers appear in the same list. A receiver in standby is woken up first. Fono can't tell that a receiver is playing another input, and will switch it.

### ESPHome voice satellites

Add the device's API encryption key on the settings page. Listening through the satellite's microphone as well needs a firmware change that is proposed for ESPHome but not merged yet; without it Fono listens on your computer.

### Speech isn't lost

If a Cast device is playing something, Fono speaks on your computer instead. If the speaker is off or can't fetch the audio, the speech plays on your computer and a notification says why.

Fono sets its own speech volume (the speaker's own, 30%, 50% or 70%) and gives the speaker its volume back afterwards. The audio goes from your computer to the device over your network. See the [network speakers guide](https://github.com/bogdanr/fono/blob/main/docs/network-speakers.md).

## Home Assistant Container or Core

Apps need Home Assistant OS or a Supervised install. **With Container or Core, run the Fono image yourself** and add it with the Wyoming Protocol integration.

```
$ docker run -d --name fono --restart unless-stopped \
 -p 10300:10300 -v fono-data:/data ghcr.io/bogdanr/fono:latest
```

### Connect it

In Home Assistant, go to Settings → Devices & services → Add integration → Wyoming Protocol, and enter the host's address and port 10300. Then pick Fono in a voice assistant.

### Only the parts you want

Set `FONO_SERVICES=asr` to use Fono for speech-to-text and keep another engine, such as Piper, for the voice. The services are `asr`, `tts`, `wake` and `handle`, the conversation agent.

### ARM64 and graphics cards

The same image runs on Intel and AMD machines and on ARM64 boards such as the Raspberry Pi 5. It uses the processor by default; pass `/dev/dri` for Intel or AMD graphics, or use the NVIDIA Container Toolkit.

### Processors without AVX2

On a processor such as an Intel Atom, local speech-to-text and the local language model switch off and say so. Local voices and the wake word still work, and a cloud key covers the rest.

With Docker's default bridge network, Home Assistant can't discover the container, so add it by address. Wyoming has no authentication that Home Assistant sends, so keep port 10300 on a trusted network. The [Home Assistant guide](https://github.com/bogdanr/fono/blob/main/docs/home-assistant.md) covers Docker Compose, settings and cloud providers.

## Questions

### Can I run a Home Assistant voice assistant locally, without the cloud?

Yes. With the Fono app, speech-to-text, the voice and the wake word run on your Home Assistant machine, and nothing leaves your network. The conversation agent can use a local language model too. Cloud providers are optional.

### Is Fono an alternative to the Whisper and Piper apps?

It can replace both. Fono uses Whisper for speech-to-text and has its own local voices, and it adds a wake word and a conversation agent in the same app. You can also mix: use Fono for speech-to-text and keep Piper for the voice.

### Which wake word does Fono use?

Fono detects the wake word on its own machine, so the audio stays there. Fono's own “Hey Fono” model is not published yet. Until it is, Fono offers Home Assistant “Hey Jarvis”, a community openWakeWord model licensed for non-commercial use.

### Can it turn on my lights and control other devices?

Yes. The app sets up Home Assistant's Model Context Protocol Server integration, and the conversation agent can then control the devices you expose to Assist. Commands that have worked twice run straight away the next time.

### How do I add Fono to Home Assistant Container or Core?

Run the Fono Docker image (ghcr.io/bogdanr/fono) with port 10300 published, then add it in Home Assistant with the Wyoming Protocol integration, using the host's address and port 10300.

### Does it run on a Raspberry Pi?

The app and the Docker image are built for amd64 and ARM64, and the image runs on ARM64 boards such as the Raspberry Pi 5. How fast local speech-to-text runs depends on the board; any part can use a cloud provider instead.

## More you can do with Fono

[An offline voice assistant: Ask out loud and hear the answer, with a language model on your computer.](https://fono.page/offline-voice-assistant/) [Talk with your coding agents: Claude Code, Codex, OpenCode and others speak to you and listen for your answer.](https://fono.page/voice-coding-agents/) [Fono compared: How Fono differs from other dictation and voice tools.](https://fono.page/compare/)

## Add Fono to Home Assistant.

One click adds the repository. **If Fono is useful to you, a star on GitHub helps other people find it.**

[Add to Home Assistant](https://my.home-assistant.io/redirect/supervisor_add_addon_repository/?repository_url=https%3A%2F%2Fgithub.com%2Fbogdanr%2Ffono-hassio) [Star on GitHub](https://github.com/bogdanr/fono)
