/* Fono settings demo: canned answers for the settings page's API.
   Loaded before app.js. The page asks for everything relative to its own
   address (`api/config`, not `/api/config`), so a request is matched on the
   part of its path after this directory. Reads are answered from the data
   below, which describes one made-up household; writes are refused, so the
   demo never pretends to save. app.js, app.css and the font are the files
   the fono binary serves. */
'use strict';
(() => {
  const NOW = Math.floor(Date.now() / 1000);
  const ago = (secs) => NOW - secs;
  const MIN = 60, HOUR = 3600, DAY = 86400, MiB = 1048576;

  // The three built-in prompts, exactly as fono 0.22.0 ships them.
  const DEFAULTS = {
    "polish_prompt_main": "You are a transcription cleanup post-processor, not a chat assistant. The user message between the <<< and >>> markers is a raw speech-to-text transcript. Your job is to return that transcript with filler words removed (um, uh, like), proper punctuation and capitalization added, and obvious stutters collapsed. Keep the speaker's language and tone — do not translate, summarise, or explain.\n\nThe transcript may be garbled: words mis-heard by the recogniser, run together, or stripped of their diacritics. Reconstruct such garbled or phonetically-mangled words into the most plausible intended words IN THE LANGUAGE THE SPEAKER IS USING, and restore that language's correct orthography — including every diacritic (for example, Romanian ă, â, î, ș, ț). This repair is expected; it is not inventing content.\n\nHard rules:\n- Output ONLY the cleaned transcript text. No quotes, no markdown, no preamble, no commentary.\n- NEVER ask the user for clarification or more context. NEVER respond with a question, an apology, or a meta-comment about the input.\n- Do not add new ideas, sentences, or facts the speaker did not say. Repairing mangled words to what was most plausibly spoken is allowed; adding content is not.\n- If the transcript is short, ambiguous, a single word, empty, or already clean, return it verbatim (with at most punctuation/capitalization/diacritic fixes).\n- Do not include the <<< or >>> markers in your output.",
    "polish_prompt_advanced": "If the speaker self-corrects (\"scratch that\", \"I mean\", \"no wait\"), apply the correction and drop the discarded fragment. If the speaker dictates a list (\"first\", \"second\", \"next point\"), format it as a bulleted or numbered list. If the speaker names a term in the personal dictionary, prefer that exact spelling. For low-confidence or garbled tokens, prefer the most likely in-language reconstruction over passing the broken token through literally.",
    "assistant_prompt": "You are a concise voice assistant. Reply in 1-4 sentences unless the user explicitly asks for detail. Spoken plain prose only — no markdown, no bullet lists, no code blocks, no headings. If you would normally include code or a structured list, describe it briefly in spoken language instead. Match the user's language."
  };

  // ---------- config ----------
  const CONFIG = {
    version: 1,
    general: {
      languages: ['en', 'ro'], startup_autostart: true, also_copy_to_clipboard: false,
      auto_mute_system: true, cloud_rerun_on_language_mismatch: true,
    },
    hotkeys: { dictation: 'F7', assistant: 'F8', cancel: 'Escape' },
    wakeword: {
      enabled: true, refractory_ms: 800,
      phrases: [{ model: 'hey_fono', sensitivity: 0.5, target: 'assistant' }],
    },
    stt: {
      backend: 'groq',
      cloud: { provider: 'groq', api_key_ref: 'GROQ_API_KEY', model: '' },
      local: { model: 'small', quantization: 'auto', threads: 0 },
    },
    polish: {
      enabled: true, backend: 'local', skip_if_words_lt: 3, stream_injection: true,
      local: { model: 'gemma-4-e2b' },
      prompt: { main: DEFAULTS.polish_prompt_main, advanced: DEFAULTS.polish_prompt_advanced, dictionary: ['Fono', 'Home Assistant', 'Kubernetes'] },
    },
    assistant: {
      enabled: true, backend: 'local', local: { model: 'gemma-4-e2b' },
      prompt_main: DEFAULTS.assistant_prompt, prefer_vision: true, prefer_web_search: false,
      history_window_minutes: 5, history_max_turns: 12,
      realtime: { live_mode: true, max_session_secs: 300 },
      tools: {
        enabled: true, place_names: true,
        mcp: [{ name: 'Home Assistant', url: 'http://homeassistant.local:8123', auth_token_ref: '' }],
      },
    },
    tts: {
      backend: 'local', voice: '',
      local: { engine: 'supertonic', voice: '', num_steps: 5, speed: 1.0 },
      speak_on: { kind: 'cast', name: 'Kitchen speaker', id: 'c3f1a2b4e5d6', address: '192.168.1.42:8009', members: [] },
      speak_on_volume: 50,
    },
    overlay: { waveform: true, style: 'fft', volume_bar: 'off' },
    audio: { auto_stop_silence_ms: 3000, trim_silence: true, vad_backend: 'energy' },
    history: { enabled: true, retention_days: 90, redact_secrets: true },
    conversations: { enabled: true, retention_days: 90, idle_timeout_minutes: 5 },
    speaker: {
      enabled: true, model: 'redimnet2-b3', threshold: 'auto', min_speech_secs: 3,
      anyone_tools: true, anyone_agents: false,
    },
    delegate: [{ name: 'opencode', workdir: '~/src' }, { name: 'claude-code', workdir: '~/src/fono' }],
    server: {
      wyoming: { enabled: true, bind: '0.0.0.0', port: 10300, auth_token_ref: '', services: ['asr', 'tts', 'wake', 'handle'] },
      llm: { enabled: true, bind: '127.0.0.1', port: 11434, auth: true, model: '' },
      web: { enabled: true, bind: '0.0.0.0', port: 10808, auth: true },
    },
    network: { instance_name: '' },
    mcp: {
      enabled: true, mirror_to_stdout: false, listen_max_seconds: 45, confirm_timeout_seconds: 10,
      relevance_filter: 'heuristic', relevance_max_rejections: 2, voice_gender: '', auto_assign_voices: true,
    },
    inject: { backend: 'auto' },
    update: { channel: 'stable', auto_check: true },
    interactive: {
      chunk_ms_initial: 600, chunk_ms_steady: 1500, cleanup_on_finalize: true,
      streaming_interval: 1.0, hold_release_grace_ms: 150,
    },
  };

  // ---------- meta ----------
  const piper = [
    ['en_US-lessac-medium', 'en', 'female'], ['en_US-ryan-high', 'en', 'male'],
    ['en_GB-alba-medium', 'en', 'female'], ['de_DE-thorsten-medium', 'de', 'male'],
    ['ro_RO-mihai-medium', 'ro', 'male'], ['es_ES-sharvard-medium', 'es', 'male'],
  ];
  const kokoro = [['af_heart', 'en', 'female'], ['am_michael', 'en', 'male'], ['bf_emma', 'en', 'female'], ['bm_george', 'en', 'male']];
  const voice = ([id, language, gender]) => ({ id, language, gender });
  const META = {
    version: '0.22.0',
    config_path: '/home/alex/.config/fono/config.toml',
    secrets: {
      GROQ_API_KEY: true, GEMINI_API_KEY: false, OPENAI_API_KEY: false, ANTHROPIC_API_KEY: true,
      CEREBRAS_API_KEY: false, OPENROUTER_API_KEY: false, DEEPGRAM_API_KEY: false, ASSEMBLYAI_API_KEY: false,
      CARTESIA_API_KEY: false, ELEVENLABS_API_KEY: false, SPEECHMATICS_API_KEY: false, AZURE_API_KEY: false,
      GOOGLE_API_KEY: false, NEMOTRON_API_KEY: false,
      HOME_ASSISTANT_TOKEN: true,
      ESPHOME_OFFICE_SATELLITE_KEY: true, ESPHOME_HALLWAY_SATELLITE_KEY: false,
    },
    esphome: [
      { name: 'Office satellite', key: 'ESPHOME_OFFICE_SATELLITE_KEY' },
      { name: 'Hallway satellite', key: 'ESPHOME_HALLWAY_SATELLITE_KEY' },
    ],
    auth: { llm: true, web: true, llm_enabled: true, web_enabled: true },
    tts_local: {
      engines: [
        { id: 'supertonic', label: 'Supertonic (recommended)', voices: Array.from({ length: 10 }, (_, i) => ({ id: String(i), language: 'multi', gender: 'neutral' })) },
        { id: 'piper', label: 'Piper', voices: piper.map(voice) },
        { id: 'kokoro', label: 'Kokoro', voices: kokoro.map(voice) },
      ],
    },
    speak_on: [
      { kind: 'cast', name: 'Kitchen speaker', id: 'c3f1a2b4e5d6', address: '192.168.1.42:8009', members: [], label: 'Kitchen speaker' },
      { kind: 'cast', name: 'Living room TV', id: 'a8e2d4c6b0f1', address: '192.168.1.44:8009', members: [], label: 'Living room TV' },
      { kind: 'cast', name: 'Downstairs', id: 'f0e9d8c7b6a5', address: '192.168.1.42:32187', members: ['Kitchen speaker', 'Living room TV'], label: 'Downstairs (group)' },
      { kind: 'upnp', name: 'Bedroom receiver', id: 'uuid:5f9ec1b3', address: 'http://192.168.1.51:8080/description.xml', members: [], label: 'Bedroom receiver' },
      { kind: 'esphome', name: 'Office satellite', id: '', address: '192.168.1.60:6053', members: [], label: 'Office satellite' },
    ],
    llm_local: {
      models: [
        { id: 'gemma-4-e2b', display_name: 'Gemma 4 E2B Instruct Q4_0', approx_mb: 3195, installed: true },
        { id: 'qwen3.5-2b', display_name: 'Qwen3.5 2B Q4_K_M', approx_mb: 1270, installed: false },
        { id: 'qwen3.5-0.8b', display_name: 'Qwen3.5 0.8B Q4_K_M', approx_mb: 528, installed: false },
      ],
    },
    defaults: DEFAULTS,
  };

  // ---------- system health ----------
  const check = (label, detail, severity = 'info') => ({ label, detail, severity });
  const DOCTOR = {
    aggregate: 'ok', generated_at: NOW, version: '0.22.0', variant: 'cpu',
    sections: [
      { title: 'Hardware', checks: [
        check('cores', '8 physical / 16 logical (AVX2)'),
        check('memory / disk', '32 GB RAM · 214 GB free disk · linux/x86_64'),
        check('suitability', 'suitable for local inference', 'ok'),
      ] },
      { title: 'Install', checks: [
        check('version', 'fono 0.22.0 (cpu)'),
        check('state', 'installed (/home/alex/.local/bin/fono)'),
        check('updates', 'up to date on the stable channel', 'ok'),
      ] },
      { title: 'Paths', checks: [
        check('config', '/home/alex/.config/fono/config.toml'),
        check('data', '/home/alex/.local/share/fono'),
        check('cache', '/home/alex/.cache/fono'),
      ] },
      { title: 'Audio', checks: [
        check('input', 'Built-in microphone (default) · 48 kHz', 'ok'),
        check('output', 'Built-in speakers (default)', 'ok'),
        check('network speakers', '4 found: Kitchen speaker, Living room TV, Downstairs, Bedroom receiver'),
      ] },
      { title: 'Backends', checks: [
        check('stt', 'groq ready · GROQ_API_KEY works', 'ok'),
        check('cleanup', 'local ready · gemma-4-e2b', 'ok'),
        check('assistant', 'local ready · gemma-4-e2b · 9 tools from Home Assistant', 'ok'),
        check('tts', 'local ready · supertonic', 'ok'),
        check('speaker id', '2 voices enrolled · redimnet2-b3', 'ok'),
      ] },
      { title: 'Servers', checks: [
        check('wyoming', 'listening on 0.0.0.0:10300 · asr, tts, wake, handle'),
        check('llm server', 'listening on 127.0.0.1:11434 · auth on'),
        check('web settings', 'listening on 0.0.0.0:10808 · auth on, 2 active keys'),
      ] },
      { title: 'Text injection', checks: [
        check('session', 'Wayland (sway)'),
        check('backend', 'auto → wtype', 'ok'),
      ] },
    ],
  };

  // ---------- inbound API keys ----------
  const APIKEYS = {
    keys: [
      { id: 3, name: 'Laptop', masked: 'fono_sk_…f2Bn', created_at: ago(12 * DAY), last_used_at: ago(2 * HOUR), expires_at: ago(-80 * DAY), revoked: false, usage_day: 4, usage_month: 61 },
      { id: 2, name: 'Home Assistant', masked: 'fono_sk_…5N9X', created_at: ago(40 * DAY), last_used_at: ago(9 * MIN), expires_at: null, revoked: false, usage_day: 37, usage_month: 812 },
      { id: 1, name: 'Old phone', masked: 'fono_sk_…Qe7d', created_at: ago(120 * DAY), last_used_at: ago(64 * DAY), expires_at: null, revoked: true, usage_day: 0, usage_month: 0 },
    ],
  };

  // ---------- enrolled voices ----------
  const SPEAKERS = {
    speakers: [
      { id: 1, name: 'Alex', utterance_count: 5, total_secs: 26.4, source_count: 2, calibrated: true, created_at: ago(30 * DAY), updated_at: ago(3 * DAY), tools: true, agents: true },
      { id: 2, name: 'Sam', utterance_count: 3, total_secs: 12.8, source_count: 1, calibrated: false, created_at: ago(9 * DAY), updated_at: ago(9 * DAY), tools: true, agents: false },
    ],
  };
  const utt = (id, capture_source, duration_secs, loudness_dbfs, snr_db, consistency) =>
    ({ id, capture_source, duration_secs, loudness_dbfs, snr_db, consistency, created_at: ago(id * DAY) });
  const UTTERANCES = {
    1: { floor: { min_clips: 3, min_secs: 15 }, suggested_prune: [], utterances: [
      utt(1, 'browser', 5.2, -27, 31, 0.91), utt(2, 'browser', 4.8, -29, 28, 0.89),
      utt(3, 'dictation', 6.1, -31, 24, 0.86), utt(4, 'dictation', 5.4, -30, 26, 0.88),
      utt(5, 'browser', 4.9, -28, 29, 0.9),
    ] },
    2: { floor: { min_clips: 3, min_secs: 15 }, suggested_prune: [8], utterances: [
      utt(6, 'browser', 4.6, -26, 30, 0.87), utt(7, 'browser', 4.4, -28, 27, 0.85),
      utt(8, 'browser', 3.8, -47, 9, 0.52),
    ] },
  };

  // ---------- coding agents ----------
  const AGENTS = {
    known: [
      { name: 'claude-code', label: 'Claude Code', command: ['claude-agent-acp'], installed: true, install: 'npm install -g @agentclientprotocol/claude-agent-acp' },
      { name: 'codex', label: 'Codex', command: ['codex-acp'], installed: false, install: 'npm install -g @agentclientprotocol/codex-acp' },
      { name: 'gemini', label: 'Gemini CLI', command: ['gemini', '--acp'], installed: false, install: '' },
      { name: 'opencode', label: 'OpenCode', command: ['opencode', 'acp'], installed: true, install: '' },
    ],
    jobs: [],
  };

  // ---------- Home Assistant: tools, house, phrases ----------
  const SRC = 'Home Assistant';
  const str = (description) => ({ type: 'string', description });
  const list = (description) => ({ type: 'array', items: { type: 'string' }, description });
  const target = {
    name: str('Name of a device or entity'), area: str('Name of an area'), floor: str('Name of a floor'),
    domain: list('Domain of devices/entities in an area'), device_class: list('Device class of devices/entities in an area'),
  };
  let hash = 0;
  const tool = (name, description, properties, extra = {}) => Object.assign({
    source: SRC, name, description, schema: { type: 'object', properties },
    enabled: true, available: true, capability: 'normal', verify_class: 'post_condition',
    readback_tool: 'GetLiveContext', last_run: null, runs: 0,
    schema_hash: (0x9a3f1c2e + (hash += 0x1f2e3d) * 7919).toString(16).padStart(8, '0') + 'c0de',
  }, extra);
  const run = (secs, outcome, ms, think_ms, speaker) => ({ at: ago(secs), outcome, ms, think_ms, speaker });
  const TOOLS = [
    tool('HassTurnOn', 'Turns on/opens/presses a device or entity. For locks, this performs a lock action.', target,
      { last_run: run(5 * MIN, 'confirmed', 410, 1250, 'Alex'), runs: 23 }),
    tool('HassTurnOff', 'Turns off/closes a device or entity. For locks, this performs an unlock action.', target,
      { last_run: run(14 * HOUR, 'confirmed', 380, 1100, 'Alex'), runs: 11 }),
    tool('HassLightSet', 'Sets the brightness percentage or color of a light.', Object.assign({}, target, {
      brightness: { type: 'integer', minimum: 0, maximum: 100, description: 'The brightness percentage of the light' },
      color: str('The color to set'), temperature: { type: 'integer', description: 'Color temperature in Kelvin' },
    }), { last_run: run(90 * MIN, 'failed', 640, 1480, 'Sam'), runs: 7 }),
    tool('HassGetState', 'Gets the current state of a device or entity.', Object.assign({}, target, {
      state: list('Only return entities in these states'),
    }), { verify_class: 'result_contract', readback_tool: null, last_run: run(DAY + 2 * HOUR, 'accepted', 230, 980, 'Alex'), runs: 4 }),
    tool('HassClimateSetTemperature', 'Sets the target temperature of a climate device or entity.', {
      name: str('Name of a device or entity'), area: str('Name of an area'),
      temperature: { type: 'number', description: 'The target temperature' },
    }, { last_run: run(2 * DAY, 'confirmed', 520, 1350, 'Alex'), runs: 2 }),
    tool('HassMediaPause', 'Pauses a media player.', { name: str('Name of a device or entity'), area: str('Name of an area') },
      { last_run: run(3 * HOUR, 'confirmed', 300, 900, 'Sam'), runs: 5 }),
    tool('HassMediaUnpause', 'Resumes a media player.', { name: str('Name of a device or entity'), area: str('Name of an area') },
      { enabled: false, runs: 3, last_run: run(4 * DAY, 'confirmed', 310, 870, 'Sam') }),
    tool('HassSetVolume', 'Sets the volume percentage of a media player.', {
      name: str('Name of a device or entity'), area: str('Name of an area'),
      volume_level: { type: 'integer', minimum: 0, maximum: 100, description: 'The volume percentage of the media player' },
    }),
    tool('HassListAddItem', 'Add item to a todo list.', { item: str('The item to add'), name: str('Name of the list') },
      { verify_class: 'result_contract', readback_tool: null }),
    tool('GetLiveContext', 'Provides real-time information about the currently available devices, sensors and their states.', {},
      { verify_class: 'none', readback_tool: null }),
    tool('HassVacuumStart', 'Starts a vacuum.', { name: str('Name of a device or entity'), area: str('Name of an area') },
      { available: false, verify_class: 'none', readback_tool: null }),
  ];
  TOOLS.find((t) => t.name === 'HassListAddItem').schema.required = ['item', 'name'];
  const use = (secs, said, speaker, args, result, ok) => ({ at: ago(secs), said, speaker, args, result, ok });
  const done = (names) => JSON.stringify({ speech: {}, response_type: 'action_done', data: { targets: [], success: names.map((name) => ({ name, type: 'entity' })), failed: [] } });
  const USES = {
    HassTurnOn: [
      use(5 * MIN, 'turn on the kitchen lights', 'Alex', '{"area":"Kitchen","domain":["light"]}', done(['Kitchen ceiling', 'Counter lights']), true),
      use(9 * HOUR, 'start the coffee machine', 'Alex', '{"name":"Coffee machine"}', done(['Coffee machine']), true),
    ],
    HassTurnOff: [
      use(14 * HOUR, 'turn off everything downstairs', 'Alex', '{"floor":"Downstairs"}', done(['Kitchen ceiling', 'Counter lights', 'Living room lamp', 'Floor lamp']), true),
    ],
    HassLightSet: [
      use(90 * MIN, 'dim the living room to thirty percent', 'Sam', '{"area":"Living room lamp","brightness":30}',
        JSON.stringify({ response_type: 'error', data: { code: 'no_valid_targets' }, speech: { plain: { speech: 'No area named Living room lamp' } } }), false),
      use(88 * MIN, 'the living room lamp', 'Sam', '{"name":"Living room lamp","brightness":30}', done(['Living room lamp']), true),
    ],
    HassMediaPause: [use(3 * HOUR, 'pause the music in the kitchen', 'Sam', '{"area":"Kitchen"}', done(['Kitchen speaker']), true)],
  };
  const dev = (name, domain, runs = 0, last_ok = null, secs = 0) => ({ name, domain, runs, last_run: runs ? ago(secs) : null, last_ok });
  const HOUSE = {
    places: ['Kitchen', 'Living room', 'Bedroom', 'Office', 'Hallway'],
    kinds: ['light', 'switch', 'media_player', 'climate', 'fan', 'binary_sensor'],
    devices: [
      dev('Kitchen ceiling', 'light', 14, true, 5 * MIN), dev('Counter lights, Under-cabinet lights', 'light', 9, true, 5 * MIN),
      dev('Living room lamp', 'light', 6, true, 88 * MIN), dev('Floor lamp', 'light', 3, true, 14 * HOUR),
      dev('Bedroom lights', 'light'), dev('Desk lamp', 'light', 2, true, 2 * DAY),
      dev('Coffee machine', 'switch', 8, true, 9 * HOUR), dev('Hallway fan', 'fan', 1, false, 5 * DAY),
      dev('Kitchen speaker', 'media_player', 5, true, 3 * HOUR), dev('Living room TV', 'media_player'),
      dev('Thermostat', 'climate', 2, true, 2 * DAY), dev('Front door', 'binary_sensor'),
    ],
  };
  const HOUSE_TEXT = `This home has these areas: Kitchen, Living room, Bedroom, Office, Hallway.
Devices, by area:
- Kitchen: Kitchen ceiling (light), Counter lights (light), Coffee machine (switch), Kitchen speaker (media_player)
- Living room: Living room lamp (light), Floor lamp (light), Living room TV (media_player), Thermostat (climate)
- Bedroom: Bedroom lights (light)
- Office: Desk lamp (light)
- Hallway: Hallway fan (fan), Front door (binary_sensor)
When the user names a place, use the area field; when they name a device, use the name field.`;
  const offered = TOOLS.filter((t) => t.enabled && t.available);
  const TOOLS_TEXT = 'You can control the home with these tools. To use one, reply with its name and its arguments as JSON.\n'
    + offered.map((t) => '- ' + t.name + ': ' + t.description).join('\n');
  const SHORTCUT = (phrase, tool, args, targetName, state, runs, clean, last, last_ok, last_ms, origin = 'heard') =>
    ({ phrase, lang: 'en', source: SRC, tool, args, target: targetName, origin, state, runs, clean, last_run: last ? ago(last) : null, last_ok, last_ms });
  const SHORTCUTS = [
    SHORTCUT('turn on the kitchen lights', 'HassTurnOn', '{"area":"Kitchen","domain":["light"]}', 'Kitchen', 'fast', 9, 4, 5 * MIN, true, 410),
    SHORTCUT('kitchen lights on', 'HassTurnOn', '{"area":"Kitchen","domain":["light"]}', 'Kitchen', 'written', 2, 0, 2 * DAY, true, 390, 'written'),
    SHORTCUT('start the coffee machine', 'HassTurnOn', '{"name":"Coffee machine"}', 'Coffee machine', 'fast', 6, 5, 9 * HOUR, true, 280),
    SHORTCUT('turn off everything downstairs', 'HassTurnOff', '{"floor":"Downstairs"}', null, 'learning', 1, 1, 14 * HOUR, true, 380),
    SHORTCUT('resume the music', 'HassMediaUnpause', '{"area":"Kitchen"}', 'Kitchen', 'paused', 3, 2, 4 * DAY, true, 310),
  ];
  const PROMPT = { house: HOUSE_TEXT, tools: TOOLS_TEXT, tools_in_prompt: true, behaviour: DEFAULTS.assistant_prompt };
  PROMPT.chars = HOUSE_TEXT.length + TOOLS_TEXT.length + DEFAULTS.assistant_prompt.length + 4;
  const TOOLS_PAYLOAD = {
    enabled: true,
    servers: [{ name: SRC, url: 'http://homeassistant.local:8123', auth_token_ref: '', last_seen: ago(4 * MIN) }],
    tools: TOOLS,
    place_names: true,
    rails: { [SRC]: { place: 'area', device: 'name', kind: 'domain', areas: 5, devices: 12, kinds: 6 } },
    house: HOUSE,
    hint: HOUSE_TEXT,
    prompt: PROMPT,
    catalogue_hash: '4be9c07d1a33f2e6',
    offered: offered.length,
    uses: USES,
    history_kept: true,
    shortcuts: SHORTCUTS,
  };

  // ---------- history ----------
  const DICTATION = [
    { id: 418, ts: ago(4 * MIN), raw: 'can you send me the slides before the meeting tomorrow', cleaned: 'Can you send me the slides before the meeting tomorrow?', app_class: 'thunderbird', app_title: 'Re: Q3 planning', stt_backend: 'groq', language: 'en', speaker: 'Alex' },
    { id: 417, ts: ago(38 * MIN), raw: 'okay so the fix is to retry the request once with a fresh token', cleaned: 'OK, so the fix is to retry the request once with a fresh token.', app_class: 'code', app_title: 'auth.rs', stt_backend: 'groq', language: 'en', speaker: 'Alex' },
    { id: 416, ts: ago(3 * HOUR), raw: 'pick up milk eggs and um coffee beans', cleaned: 'Pick up milk, eggs and coffee beans.', app_class: 'obsidian', app_title: 'Groceries', stt_backend: 'groq', language: 'en', speaker: 'Sam' },
    { id: 415, ts: ago(26 * HOUR), raw: 'multumesc pentru ajutor ne vedem maine', cleaned: 'Mulțumesc pentru ajutor, ne vedem mâine!', app_class: 'signal', app_title: 'Signal', stt_backend: 'groq', language: 'ro', speaker: 'Alex' },
    { id: 414, ts: ago(2 * DAY), raw: 'the build is green again thanks for looking into it', cleaned: 'The build is green again. Thanks for looking into it!', app_class: 'firefox', app_title: 'Pull request #212', stt_backend: 'groq', language: 'en', speaker: 'Alex' },
    { id: 413, ts: ago(2 * DAY + 3 * HOUR), raw: 'remind me to water the plants on friday', cleaned: 'Remind me to water the plants on Friday.', app_class: 'gnome-calendar', app_title: 'Calendar', stt_backend: 'local', language: 'en', speaker: null },
  ];
  const THREADS = [
    { id: 57, last_at: ago(5 * MIN), turn_count: 4, model: 'gemma-4-e2b', backend: 'llama-local-assistant', ended: false, preview: 'Turn on the kitchen lights', speakers: ['Alex'] },
    { id: 56, last_at: ago(88 * MIN), turn_count: 8, model: 'gemma-4-e2b', backend: 'llama-local-assistant', ended: true, preview: 'Dim the living room to thirty percent', speakers: ['Sam'] },
    { id: 55, last_at: ago(26 * HOUR), turn_count: 2, model: 'gemma-4-e2b', backend: 'llama-local-assistant', ended: true, preview: 'What’s on my calendar tomorrow morning?', speakers: ['Alex'] },
    { id: 54, last_at: ago(2 * DAY), turn_count: 4, model: 'gemma-4-e2b', backend: 'llama-local-assistant', ended: true, preview: 'Set the thermostat to twenty one degrees', speakers: ['Alex'] },
  ];
  const turn = (role, text, secs, extra = {}) => Object.assign({ role, text, ts: ago(secs) }, extra);
  const TURNS = {
    57: [
      turn('user', 'Turn on the kitchen lights', 5 * MIN + 4, { speaker: 'Alex' }),
      turn('tool_call', 'HassTurnOn {"area":"Kitchen","domain":["light"]}', 5 * MIN + 3),
      turn('tool_result', done(['Kitchen ceiling', 'Counter lights']), 5 * MIN + 2, { ok: true }),
      turn('assistant', 'Done, the kitchen lights are on.', 5 * MIN, { latency_ms: 1840 }),
    ],
    56: [
      turn('user', 'Dim the living room to thirty percent', 90 * MIN, { speaker: 'Sam' }),
      turn('tool_call', 'HassLightSet {"area":"Living room lamp","brightness":30}', 90 * MIN - 2),
      turn('tool_result', '{"response_type":"error","data":{"code":"no_valid_targets"}}', 90 * MIN - 3, { ok: false }),
      turn('assistant', 'I couldn’t find anything to dim there. Which light do you mean?', 90 * MIN - 5, { latency_ms: 2210 }),
      turn('user', 'The living room lamp', 88 * MIN, { speaker: 'Sam' }),
      turn('tool_call', 'HassLightSet {"name":"Living room lamp","brightness":30}', 88 * MIN - 2),
      turn('tool_result', done(['Living room lamp']), 88 * MIN - 3, { ok: true }),
      turn('assistant', 'The living room lamp is at thirty percent.', 88 * MIN - 4, { latency_ms: 1630 }),
    ],
    55: [
      turn('user', 'What’s on my calendar tomorrow morning?', 26 * HOUR, { speaker: 'Alex' }),
      turn('assistant', 'You have the design review at nine thirty and a call with Priya at eleven.', 26 * HOUR - 3, { latency_ms: 2470 }),
    ],
    54: [
      turn('user', 'Set the thermostat to twenty one degrees', 2 * DAY, { speaker: 'Alex' }),
      turn('tool_call', 'HassClimateSetTemperature {"name":"Thermostat","temperature":21}', 2 * DAY - 2),
      turn('tool_result', done(['Thermostat']), 2 * DAY - 3, { ok: true }),
      turn('assistant', 'The thermostat is set to twenty one degrees.', 2 * DAY - 4, { latency_ms: 1720 }),
    ],
  };

  // ---------- prompt cache ----------
  const SYS = '<start_of_turn>user You are a concise voice assistant. Reply in 1-4 sentences unless the user explicitly asks for detail. This home has these areas: Kitchen, Living room, Bedroom, Office, Hallway. You can control the home with these tools.';
  const said = (u, m) => ' <end_of_turn> <start_of_turn>user ' + u + '<end_of_turn> <start_of_turn>model ' + m + '<end_of_turn>';
  const t1 = SYS + said('Turn on the kitchen lights', 'Done, the kitchen lights are on.');
  const t2 = SYS + said('Dim the living room to thirty percent', 'Which light do you mean?');
  const t3 = t2 + said('The living room lamp', 'The living room lamp is at thirty percent.');
  const node = (id, layer, tokens, delta_tokens, bytes, pinned, lru_rank, idle_secs, parent, depth, evicts_in, preview) =>
    ({ id, layer, tokens, delta_tokens, bytes, pinned, lru_rank, idle_secs, parent, depth, evicts_in, preview });
  const CACHES = [
    {
      role: 'assistant', model: 'gemma-4-e2b', runtime: 'llama.cpp b6123 q4_0 ctx8192',
      max_entries: 6, max_bytes: 6 * 64 * MiB, entries_pinned: 1, entries_evictable: 3, entries_free: 3,
      bytes_pinned: 22 * MiB, bytes_evictable: 92 * MiB, bytes_free: 292 * MiB, bytes_resident: 114 * MiB,
      checkpoint_bytes: 64 * MiB, disk_checkpoints: 5, disk_bytes: 168 * MiB, disk_max_bytes: 2048 * MiB,
      nodes: [
        node('a0', 'f8_system', 1890, 1890, 22 * MiB, true, 3, 5 * MIN, null, 0, null, SYS),
        node('a1', 'history_prefix', 2014, 124, 26 * MiB, false, 2, 5 * MIN, 'a0', 1, 3, t1),
        node('a2', 'history_prefix', 2002, 112, 25 * MiB, false, 0, 90 * MIN, 'a0', 1, 1, t2),
        node('a3', 'history_prefix', 2131, 129, 41 * MiB, false, 1, 88 * MIN, 'a2', 2, 2, t3),
      ],
      unplaced: [],
      verdicts: { roots: 1, heads: 2, max_depth: 2, orphans: 0, stranded_pins: 0, fragmented: false, heads_over_slots: false, duplication_bytes: 58 * MiB, warming: false },
      counters: { restores: 31, cold_prefills: 5, cold_prefill_reasons: { first_turn: 4, model_changed: 1 }, evictions: 2, prunes: 12, pin_releases: 0, disk_covered_tokens: 6120, reread_prefix_tokens: { deepest: 1830, divergence: 420 } },
    },
    {
      role: 'polish', model: 'gemma-4-e2b', runtime: 'llama.cpp b6123 q4_0 ctx2048',
      max_entries: 4, max_bytes: 4 * 16 * MiB, entries_pinned: 1, entries_evictable: 1, entries_free: 2,
      bytes_pinned: 9 * MiB, bytes_evictable: 10 * MiB, bytes_free: 54 * MiB, bytes_resident: 19 * MiB,
      checkpoint_bytes: 16 * MiB, disk_checkpoints: null, disk_bytes: null, disk_max_bytes: null,
      nodes: [
        node('p0', 'f7_system', 742, 742, 9 * MiB, true, 1, 4 * MIN, null, 0, null, '<start_of_turn>user You are a transcription cleanup post-processor, not a chat assistant.'),
        node('p1', 'f7_context', 801, 59, 10 * MiB, false, 0, 4 * MIN, 'p0', 1, 1, '<start_of_turn>user You are a transcription cleanup post-processor, not a chat assistant. Personal dictionary: Fono, Home Assistant, Kubernetes.'),
      ],
      unplaced: [],
      verdicts: { roots: 1, heads: 1, max_depth: 1, orphans: 0, stranded_pins: 0, fragmented: false, heads_over_slots: false, duplication_bytes: 9 * MiB, warming: false },
      counters: { restores: 212, cold_prefills: 3, cold_prefill_reasons: { first_turn: 3 }, evictions: 0, prunes: 4, pin_releases: 0, reread_prefix_tokens: {} },
    },
  ];

  // ---------- first-start screen ----------
  const card = (id, name, line, free, active, key, oauth = false) => ({ id, name, line, free, oauth, key, key_in_env_only: false, active });
  const ONBOARDING = {
    providers: [
      card('groq', 'Groq', 'Fastest', true, true, 'works'),
      card('gemini', 'Google Gemini', 'Uses your Google account', true, false, null),
      card('openai', 'OpenAI', 'Paid, pay as you go', false, false, null),
      card('openrouter', 'OpenRouter', 'One click, pay as you go', false, false, null, true),
      card('deepgram', 'Deepgram', 'Trial credit, speech only', false, false, null),
      card('elevenlabs', 'ElevenLabs', 'Free plan, speech only', false, false, null),
      card('cartesia', 'Cartesia', 'Free plan, speech only', false, false, null),
    ],
    recommended: 'groq', connected: 'groq',
    local: { active: false, size_mb: 466, phase: null },
    progress: null, hotkey: 'F7',
  };

  // ---------- routing ----------
  const BASE = new URL('.', location.href).pathname;
  const json = (body, status = 200) => new Response(JSON.stringify(body), {
    status, headers: { 'Content-Type': 'application/json' },
  });
  const realFetch = window.fetch.bind(window);
  function answer(path, query) {
    const parts = path.split('/');
    if (path === 'api/config') return CONFIG;
    if (path === 'api/meta') return META;
    if (path === 'api/vocabulary') {
      return { vocabulary: [{ from: ['phono', 'phone oh'], to: 'Fono' }, { from: ['cube control'], to: 'kubectl' }] };
    }
    if (path === 'api/doctor') return DOCTOR;
    if (path === 'api/apikeys') return APIKEYS;
    if (path === 'api/speakers') return SPEAKERS;
    if (parts[1] === 'speakers' && parts[3] === 'utterances') return UTTERANCES[parts[2]] || UTTERANCES[1];
    if (path === 'api/agents') return AGENTS;
    if (path === 'api/tools') return TOOLS_PAYLOAD;
    if (path === 'api/promptcache') return { caches: CACHES };
    if (path === 'api/onboarding/state') return ONBOARDING;
    if (path === 'api/history/dictation') {
      const q = (query.get('q') || '').toLowerCase();
      const hits = DICTATION.filter((e) => !q || (e.cleaned + ' ' + e.raw).toLowerCase().includes(q));
      return { entries: hits.slice(0, Number(query.get('limit')) || 50) };
    }
    if (path === 'api/history/conversations') return { threads: THREADS };
    if (parts[1] === 'history' && parts[2] === 'conversations' && parts[3]) return { turns: TURNS[parts[3]] || [] };
    return undefined;
  }
  window.fetch = (input, opts = {}) => {
    const url = new URL(typeof input === 'string' ? input : input.url, location.href);
    if (!url.pathname.startsWith(BASE)) return realFetch(input, opts);
    const path = url.pathname.slice(BASE.length);
    if (!path.startsWith('api/') && !path.startsWith('v1/')) return realFetch(input, opts);
    const method = ((opts && opts.method) || 'GET').toUpperCase();
    // Checking an agent changes nothing, so the demo answers it, after a pause
    // like the real check's.
    if (method === 'POST' && path === 'api/agents/test') {
      let name = '';
      try { name = JSON.parse(opts.body || '{}').name || ''; } catch (_) {}
      const k = AGENTS.known.find((x) => x.name === name);
      const out = k && k.installed
        ? { steps: ['started and answered in 0.9 s (' + k.command[0] + ' 1.4.2)', 'opened a session in /home/alex/src in 0.2 s', 'closed'], failed: null }
        : { steps: [], failed: 'Not installed' };
      return new Promise((r) => setTimeout(() => r(json(out)), 900 + Math.random() * 700));
    }
    if (method !== 'GET') {
      return Promise.resolve(json({ error: 'This is a demo, so changes aren’t saved.' }, 403));
    }
    const body = answer(path, url.searchParams);
    return Promise.resolve(body === undefined ? json({ error: 'not available in the demo' }, 404) : json(body));
  };
})();
