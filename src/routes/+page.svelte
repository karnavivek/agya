<script lang="ts">
  import "@fontsource-variable/inter";
  import { invoke } from "@tauri-apps/api/core";
  import { listen } from "@tauri-apps/api/event";
  import { onMount, tick } from "svelte";

  // ------------------------------------------------------------------ types
  type Status = "running" | "done" | "error";
  type Task = {
    id: number;
    command: string;
    source: "typed" | "voice";
    status: Status;
    kind: "instant" | "llm";
    steps: string[];
    result: string;
    requestId?: string;
    startedAt: number;
    lastActivity: number; // for the watchdog
    ms?: number;
  };
  type SubmitResult = { mode: "instant" | "instant_error" | "brain"; text: string; request_id: string | null; ms: number };
  type AgyaEvent = { kind: "progress" | "final" | "error" | "status" | "voice_error"; request_id: string | null; text: string };
  type Transcript = { text: string; reason: "ok" | "silence" | "too_short" | "cancelled" | "timeout"; ms?: number; source?: string };
  type AppStatus = {
    apps: number;
    hotkey: string;
    brain: { running: boolean; ready: boolean; model: string; model_error: string; wake_word: boolean; busy: boolean };
  };
  type VoiceState = "idle" | "listening" | "transcribing";
  type Mode = "bar" | "bubble" | "hidden";
  type Preset = {
    id: string;
    label: string;
    hint: string;
    provider: "ollama" | "openai_compat" | "anthropic";
    base: string;
    needsKey: boolean;
    editableBase?: boolean;
    suggested?: string[];
  };

  // Model providers the picker offers. Keys are stored in Windows Credential Manager.
  const PRESETS: Preset[] = [
    { id: "ollama", label: "Ollama", hint: "Local · private · free", provider: "ollama", base: "http://127.0.0.1:11434", needsKey: false, editableBase: true },
    { id: "lmstudio", label: "LM Studio", hint: "Local · private · free", provider: "openai_compat", base: "http://127.0.0.1:1234/v1", needsKey: false, editableBase: true },
    { id: "anthropic", label: "Anthropic", hint: "Claude · cloud", provider: "anthropic", base: "", needsKey: true, suggested: ["claude-opus-5-5", "claude-sonnet-5-5", "claude-haiku-5-5", "claude-fable-5-2"] },
    { id: "openai", label: "OpenAI", hint: "Cloud", provider: "openai_compat", base: "https://api.openai.com/v1", needsKey: true },
    { id: "gemini", label: "Google Gemini", hint: "Cloud", provider: "openai_compat", base: "https://generativelanguage.googleapis.com/v1beta/openai", needsKey: true },
    { id: "groq", label: "Groq", hint: "Cloud · very fast", provider: "openai_compat", base: "https://api.groq.com/openai/v1", needsKey: true },
    { id: "openrouter", label: "OpenRouter", hint: "Cloud · many models", provider: "openai_compat", base: "https://openrouter.ai/api/v1", needsKey: true },
    { id: "custom", label: "Custom", hint: "Any OpenAI-compatible API", provider: "openai_compat", base: "", needsKey: false, editableBase: true },
  ];

  // ------------------------------------------------------------------ state
  let input = $state<HTMLInputElement>();
  let feedEl = $state<HTMLDivElement>();
  let text = $state("");
  let tasks = $state<Task[]>([]);
  let status = $state<AppStatus | null>(null);
  let statusNote = $state("");
  let voice = $state<VoiceState>("idle");
  let voiceSince = Date.now();
  let level = $state(0);
  let mode = $state<Mode>("bar");
  let view = $state<"feed" | "settings">("feed");
  let confirmQ = $state<{ id: number; question: string } | null>(null);
  let confirmNote = $state("");
  let bubbleHover = $state(false);
  let lastDone = $state<{ ok: boolean; at: number } | null>(null);
  // After a spoken task, Agya keeps listening a few seconds for the next one (no "Hey Agya").
  let followUp = $state(false);
  const FOLLOW_UP_S = 6;
  let history: string[] = [];
  let historyPos = -1;
  let nextId = 1;
  let hideTimer: ReturnType<typeof setTimeout> | undefined;
  let bubbleTimer: ReturnType<typeof setTimeout> | undefined;

  const running = $derived(tasks.some((t) => t.status === "running"));
  const current = $derived(tasks.findLast((t) => t.status === "running") ?? tasks.at(-1));
  const hotkey = $derived(status?.hotkey ?? "Ctrl+Alt+J");
  const bubbleState = $derived(
    voice === "listening"
      ? "listening"
      : voice === "transcribing" || running
        ? "working"
        : followUp
          ? "followup"
          : lastDone
            ? lastDone.ok
              ? "done"
              : "error"
            : "idle",
  );
  // The note beside the bubble once a task is finished.
  const note = $derived(
    mode === "bubble" && !running && voice === "idle" && lastDone
      ? { ok: lastDone.ok, title: lastDone.ok ? "Task completed" : "Couldn't finish that", sub: followUp ? "Listening for your next task…" : "" }
      : null,
  );
  let wideSent = false;
  $effect(() => {
    // Widen the bubble window (to the left) only while the note shows, so the empty
    // space never blocks clicks on whatever is underneath.
    const wide = !!note;
    if (wide !== wideSent) {
      wideSent = wide;
      invoke("bubble_wide", { wide }).catch(() => {});
    }
  });
  const placeholder = $derived(
    voice === "listening" ? "Listening… release to send" : voice === "transcribing" ? "Transcribing…" : `Type a command, or hold ${hotkey} and speak`,
  );

  // ------------------------------------------------------------------ helpers
  async function refreshStatus() {
    try {
      status = await invoke<AppStatus>("status");
    } catch {
      /* not inside Tauri (plain `npm run dev`) */
    }
  }

  async function scrollDown() {
    await tick();
    feedEl?.scrollTo({ top: feedEl.scrollHeight, behavior: "smooth" });
  }

  function say(t: string) {
    if (t) invoke("speak", { text: t });
  }

  /** Errors can be long or technical (JSON from a cloud API): never read those aloud. */
  function spokenError(text: string) {
    return text.length > 140 || /[{}<>`_]|error \d{3}/i.test(text) ? "Sorry, that didn't work. The details are in the Agya window." : text;
  }

  function setMode(m: Mode) {
    invoke("set_mode", { mode: m });
  }

  function cancelTimers() {
    clearTimeout(hideTimer);
    clearTimeout(bubbleTimer);
  }

  /** When finished in bubble mode, show ✓ / ! briefly, then tuck away (unless hovered). */
  function finishInBubble(ok: boolean) {
    lastDone = { ok, at: Date.now() };
    clearTimeout(hideTimer);
    const wait = ok ? 3500 : 8000;
    hideTimer = setTimeout(function tryHide() {
      if (bubbleHover) return void (hideTimer = setTimeout(tryHide, 1500));
      if (mode === "bubble" && !running && voice === "idle") setMode("hidden");
    }, wait);
  }

  /** A spoken task finished: show "Task completed", then listen FOLLOW_UP_S more seconds
   *  for the next task. Silence → the bubble goes away. */
  function startFollowUp(ok: boolean, reply = "") {
    lastDone = { ok, at: Date.now() };
    followUp = true;
    clearTimeout(hideTimer);
    if (mode !== "bubble") setMode("bubble");
    invoke("follow_up", { seconds: FOLLOW_UP_S }).catch(() => {});
    // The brain says when the time is up; this is only a backstop (its clock pauses
    // while Agya speaks the reply, so allow for that).
    const speaking = reply ? (reply.length / 13 + 1.5) * 1000 : 0;
    hideTimer = setTimeout(endFollowUp, FOLLOW_UP_S * 1000 + speaking + 4000);
  }

  function endFollowUp() {
    followUp = false;
    clearTimeout(hideTimer);
    if (mode !== "bubble" || running || voice !== "idle") return;
    if (bubbleHover) return void (hideTimer = setTimeout(endFollowUp, 1500));
    setMode("hidden");
  }

  function finished(t: Task, ok: boolean) {
    t.status = ok ? "done" : "error";
    t.ms = Date.now() - t.startedAt;
    const others = tasks.some((x) => x.status === "running");
    if (t.source === "voice" && !others) startFollowUp(ok, t.result);
    else if (mode === "bubble" && !others) finishInBubble(ok);
    scrollDown();
  }

  /** The "clear history" button: empty the feed and make the AI forget earlier commands. */
  function clearHistory() {
    tasks = tasks.filter((t) => t.status === "running");
    history = [];
    historyPos = -1;
    invoke("clear_history").catch(() => {});
    input?.focus();
  }

  async function run(command: string, fromVoice = false) {
    command = command.trim();
    if (!command) return;
    cancelTimers();
    lastDone = null;
    followUp = false;
    history.unshift(command);
    historyPos = -1;
    view = "feed";
    const task: Task = {
      id: nextId++,
      command,
      source: fromVoice ? "voice" : "typed",
      status: "running",
      kind: "instant",
      steps: [],
      result: "",
      startedAt: Date.now(),
      lastActivity: Date.now(),
    };
    tasks.push(task);
    if (tasks.length > 30) tasks.splice(0, tasks.length - 30);
    const t = tasks[tasks.length - 1]; // the reactive proxy
    scrollDown();
    try {
      const r = await invoke<SubmitResult>("submit", { text: command });
      if (r.mode === "brain") {
        t.kind = "llm";
        t.requestId = r.request_id ?? undefined;
        // Get out of the way while Agya works: shrink into the progress bubble.
        if (mode === "bar") bubbleTimer = setTimeout(() => running && mode === "bar" && !confirmQ && setMode("bubble"), 900);
      } else {
        t.result = r.text;
        t.ms = r.ms;
        const ok = r.mode === "instant";
        t.status = ok ? "done" : "error";
        if (fromVoice) {
          say(r.text);
          startFollowUp(ok, r.text);
        } else if (mode === "bubble") finishInBubble(ok);
        else if (ok) hideTimer = setTimeout(() => setMode("hidden"), 1500);
      }
    } catch (err) {
      t.result = String(err);
      finished(t, false);
    }
  }

  function submitTyped() {
    const t = text;
    text = "";
    run(t);
  }

  function toggleMic() {
    if (voice === "listening") invoke("listen", { action: "stop" });
    else if (voice === "idle") {
      invoke("stop_speaking");
      invoke("listen", { action: "start" });
    }
  }

  function answer(yes: boolean) {
    if (!confirmQ) return;
    invoke("confirm_answer", { id: confirmQ.id, yes });
    const t = tasks.findLast((x) => x.status === "running");
    t?.steps.push(yes ? "You said yes" : "You said no");
    confirmQ = null;
    confirmNote = "";
  }

  const YES = /^(yes|yeah|yep|yup|sure|ok|okay|do it|go ahead|confirm|please do)\b/;
  const NO = /^(no|nope|nah|stop|cancel|don'?t|do not)\b/;

  function cancelRunning() {
    const t = tasks.findLast((x) => x.status === "running" && x.requestId);
    if (t?.requestId) invoke("cancel", { requestId: t.requestId });
  }

  function onKey(ev: KeyboardEvent) {
    if (confirmQ && !text) {
      const k = ev.key.toLowerCase(); // Enter is deliberately NOT "yes"
      if (k === "y") return (ev.preventDefault(), answer(true));
      if (k === "n" || k === "escape") return (ev.preventDefault(), answer(false));
    }
    if (ev.key === "Enter") submitTyped();
    else if (ev.key === "Escape") {
      if (view === "settings") view = "feed";
      else if (voice === "listening") {
        invoke("listen", { action: "cancel" });
        voice = "idle";
      } else if (running) cancelRunning();
      else {
        invoke("stop_speaking");
        setMode("hidden");
      }
    } else if (ev.key === "ArrowUp" && history.length) {
      historyPos = Math.min(historyPos + 1, history.length - 1);
      text = history[historyPos];
      ev.preventDefault();
    } else if (ev.key === "ArrowDown") {
      historyPos = Math.max(historyPos - 1, -1);
      text = historyPos >= 0 ? history[historyPos] : "";
      ev.preventDefault();
    }
  }

  function elapsed(t: Task) {
    if (t.ms === undefined) return "";
    return t.ms < 1000 ? `${t.ms} ms` : `${(t.ms / 1000).toFixed(1)} s`;
  }

  // ------------------------------------------------------------------ settings panel
  type Settings = {
    llm: { preset: string; provider: string; model: string; base_url: string; effort: string | null };
    voice: { wake_word: boolean; speak_replies: boolean };
    has_key: Record<string, boolean>;
  };
  let saved = $state<Settings | null>(null);
  let form = $state({ preset: "ollama", model: "", base_url: "", api_key: "", effort: "", wake_word: true, speak_replies: true });
  let models = $state<string[]>([]);
  let probeMsg = $state<{ ok: boolean; text: string } | null>(null);
  let busyProbe = $state(false);
  let saving = $state(false);

  const preset = $derived(PRESETS.find((p) => p.id === form.preset) ?? PRESETS[0]);
  const hasKey = $derived(!!saved?.has_key?.[form.preset]);

  async function openSettings() {
    view = "settings";
    probeMsg = null;
    saved = await invoke<Settings>("get_settings");
    const s = saved;
    form = {
      preset: s.llm.preset || s.llm.provider || "ollama",
      model: s.llm.model,
      base_url: s.llm.base_url,
      api_key: "",
      effort: s.llm.effort ?? "",
      wake_word: s.voice.wake_word,
      speak_replies: s.voice.speak_replies,
    };
    models = preset.suggested ?? [];
    if (!preset.needsKey || hasKey) loadModels(false);
  }

  function pickPreset(p: Preset) {
    if (form.preset === p.id) return;
    form.preset = p.id;
    form.base_url = p.base;
    form.api_key = "";
    form.model = p.id === saved?.llm.preset ? saved!.llm.model : (p.suggested?.[0] ?? "");
    models = p.suggested ?? [];
    probeMsg = null;
    if (!p.needsKey || saved?.has_key?.[p.id]) loadModels(false);
  }

  function probeRequest(test: boolean) {
    return {
      preset: form.preset,
      provider: preset.provider,
      base_url: form.base_url || preset.base,
      model: form.model,
      api_key: form.api_key,
      test,
    };
  }

  async function loadModels(showMsg = true) {
    busyProbe = true;
    try {
      const r = await invoke<{ ok: boolean; models?: string[]; error?: string }>("probe_llm", { req: probeRequest(false) });
      if (r.ok && r.models) {
        models = [...new Set([...(preset.suggested ?? []), ...r.models])];
        if (showMsg) probeMsg = { ok: true, text: `Found ${r.models.length} models` };
      } else if (showMsg) probeMsg = { ok: false, text: r.error ?? "Couldn't load models" };
    } catch (e) {
      if (showMsg) probeMsg = { ok: false, text: String(e) };
    } finally {
      busyProbe = false;
    }
  }

  async function testModel() {
    if (!form.model) return (probeMsg = { ok: false, text: "Pick a model first" });
    busyProbe = true;
    probeMsg = { ok: true, text: `Testing ${form.model}…` };
    try {
      const r = await invoke<{ ok: boolean; reply?: string; ms?: number; error?: string }>("probe_llm", { req: probeRequest(true) });
      probeMsg = r.ok
        ? { ok: true, text: `Works — replied “${r.reply}” in ${((r.ms ?? 0) / 1000).toFixed(1)} s` }
        : { ok: false, text: r.error ?? "Test failed" };
    } catch (e) {
      probeMsg = { ok: false, text: String(e) };
    } finally {
      busyProbe = false;
    }
  }

  async function saveSettings(clearKey = false) {
    if (!form.model && !clearKey) return (probeMsg = { ok: false, text: "Pick a model first" });
    if (preset.needsKey && !hasKey && !form.api_key && !clearKey) return (probeMsg = { ok: false, text: "Paste your API key first" });
    saving = true;
    try {
      saved = await invoke<Settings>("save_settings", {
        llm: {
          preset: form.preset,
          provider: preset.provider,
          model: form.model,
          base_url: form.base_url || preset.base,
          effort: form.preset === "anthropic" && form.effort ? form.effort : null,
        },
        voice: { wake_word: form.wake_word, speak_replies: form.speak_replies },
        apiKey: form.api_key || null,
        clearKey,
      });
      form.api_key = "";
      probeMsg = { ok: true, text: clearKey ? "Key removed" : "Saved — Agya is switching models…" };
      setTimeout(refreshStatus, 2500);
    } catch (e) {
      probeMsg = { ok: false, text: String(e) };
    } finally {
      saving = false;
    }
  }

  // ------------------------------------------------------------------ events from Rust
  onMount(() => {
    const unlisten: Array<Promise<() => void>> = [
      listen<AgyaEvent>("agya-event", ({ payload: p }) => {
        if (p.kind === "status") {
          statusNote = p.text;
          refreshStatus();
          return;
        }
        if (p.kind === "voice_error") {
          voice = "idle";
          tasks.push({ id: nextId++, command: "Voice", source: "voice", status: "error", kind: "instant", steps: [], result: p.text, startedAt: Date.now(), lastActivity: Date.now(), ms: 0 });
          scrollDown();
          return;
        }
        const t = tasks.find((x) => x.requestId === p.request_id);
        if (!t) return;
        t.lastActivity = Date.now();
        if (p.kind === "progress") {
          t.steps.push(p.text);
          scrollDown();
        } else {
          t.result = p.text;
          if (t.source === "voice") say(p.kind === "final" ? p.text : spokenError(p.text));
          finished(t, p.kind === "final");
        }
      }),
      listen<Mode>("agya-mode", ({ payload }) => {
        mode = payload;
        bubbleHover = false;
        if (payload === "bar") lastDone = null;
      }),
      listen<VoiceState>("agya-voice", ({ payload }) => {
        voice = payload;
        voiceSince = Date.now();
        if (payload === "idle") {
          // Sent by Rust when the brain stops. Never overwrite a ✓/! result with it;
          // only tuck away a bubble that was just listening.
          level = 0;
          if (mode === "bubble" && !lastDone && !tasks.some((x) => x.status === "running")) {
            clearTimeout(hideTimer);
            hideTimer = setTimeout(() => setMode("hidden"), 1500);
          }
          return;
        }
        cancelTimers();
        if (payload === "listening") level = 0;
      }),
      listen("agya-wake", () => {
        voice = "listening";
        voiceSince = Date.now();
        lastDone = null;
        followUp = false;
        cancelTimers();
      }),
      listen<number>("agya-level", ({ payload }) => {
        level = level * 0.5 + Math.min(1, Math.sqrt(payload) * 2.2) * 0.5;
      }),
      listen<{ id: number; question: string }>("agya-confirm", ({ payload }) => {
        confirmQ = payload;
        confirmNote = "";
        view = "feed";
        cancelTimers();
        if (tasks.some((t) => t.status === "running" && t.source === "voice")) say(payload.question + " Say yes or no.");
        input?.focus();
      }),
      listen<number>("agya-confirm-done", ({ payload }) => {
        if (confirmQ?.id === payload) confirmQ = null;
      }),
      listen<Transcript>("agya-transcript", ({ payload: t }) => {
        voice = "idle";
        voiceSince = Date.now();
        level = 0;
        if (confirmQ && t.reason === "ok") {
          const said = t.text.toLowerCase().replace(/^(hey |hi )?agya[,.!\s]*/, "").trim();
          if (YES.test(said)) answer(true);
          else if (NO.test(said)) answer(false);
          else confirmNote = `Heard “${t.text}” — please say yes or no.`;
          return;
        }
        if (t.reason === "ok" && t.text) run(t.text, true);
        else if (t.source === "followup") endFollowUp(); // nothing more was said
        else if (t.reason === "silence" && t.source !== "wake") {
          tasks.push({ id: nextId++, command: "(voice)", source: "voice", status: "error", kind: "instant", steps: [], result: "I didn't catch that — try again?", startedAt: Date.now(), lastActivity: Date.now(), ms: 0 });
          scrollDown();
        } else if (mode === "bubble" && !running) setMode("hidden"); // "Hey Agya" with no command
      }),
      listen("bar-shown", () => {
        cancelTimers();
        input?.focus();
        input?.select();
        refreshStatus();
        scrollDown();
      }),
    ];
    const watchdog = setInterval(() => {
      const now = Date.now();
      for (const t of tasks) {
        if (t.status === "running" && now - t.lastActivity > 180_000) {
          if (t.requestId) invoke("cancel", { requestId: t.requestId });
          t.result = "No response from the AI for 3 minutes, so I stopped this task.";
          finished(t, false);
        }
      }
      // A bubble with nothing to show (not working, not listening) goes away.
      const anyRunning = tasks.some((x) => x.status === "running");
      if (mode === "bubble" && !anyRunning && voice === "idle" && !confirmQ && !followUp) {
        const doneFor = lastDone ? now - lastDone.at : Infinity;
        if (doneFor > (lastDone?.ok === false ? 10_000 : 6_000) && (!bubbleHover || doneFor > 20_000)) setMode("hidden");
      }
      if (voice !== "idle" && now - voiceSince > 30_000) {
        voice = "idle"; // a lost "listening"/"transcribing" state
        voiceSince = now;
        if (mode === "bubble" && !tasks.some((x) => x.status === "running")) setMode("hidden");
      }
    }, 5000);

    refreshStatus();
    input?.focus();
    return () => {
      clearInterval(watchdog);
      unlisten.forEach((u) => u.then((f) => f()));
    };
  });
</script>

{#if mode === "hidden"}
  <!-- nothing: a hidden window must never leave anything visible behind -->
{:else if mode === "bubble"}
  <!-- ─────────────── bubble: progress ring in the top-right corner ─────────────── -->
  {#if note}
    <div class="bubble-note" class:err={!note.ok} role="status">
      <span class="note-icon" aria-hidden="true">{note.ok ? "✓" : "!"}</span>
      <span class="note-text"><b>{note.title}</b>{#if note.sub}<small>{note.sub}</small>{/if}</span>
    </div>
  {/if}
  <div class="bubble-wrap" class:wide={!!note}>
    <button
      class="bubble st-{bubbleState}"
      style="--level: {level}"
      onclick={() => setMode("bar")}
      onmouseenter={() => (bubbleHover = true)}
      onmouseleave={() => (bubbleHover = false)}
      title={current ? `${current.command}${current.steps.length ? "\n→ " + current.steps.at(-1) : ""}${current.result ? "\n" + current.result : ""}\n\nClick to expand` : "Click to open Agya"}
      aria-label="Agya — click to expand"
    >
      <svg class="ring" viewBox="0 0 80 80" aria-hidden="true">
        <circle class="track" cx="40" cy="40" r="36" />
        <circle class="arc" cx="40" cy="40" r="36" pathLength="100" />
      </svg>
      <img class="core" src="/agya-logo.svg" alt="" />
      {#if bubbleState === "done"}<span class="badge ok">✓</span>{/if}
      {#if bubbleState === "error"}<span class="badge err">!</span>{/if}
      {#if running && current?.steps.length}<span class="badge count">{current.steps.length}</span>{/if}
    </button>
  </div>
{:else}
  <!-- ─────────────── full command bar ─────────────── -->
  <main class="bar" class:listening={voice === "listening"}>
    <header>
      <img class="logo" class:busy={running || voice === "transcribing"} src="/agya-logo.svg" alt="Agya" />
      <!-- svelte-ignore a11y_autofocus -->
      <input
        bind:this={input}
        bind:value={text}
        onkeydown={onKey}
        {placeholder}
        readonly={voice !== "idle"}
        spellcheck="false"
        autocomplete="off"
        autofocus
      />
      <button class="icon mic {voice}" style="--level: {level}" onclick={toggleMic} title={voice === "listening" ? "Stop and send" : `Talk (or hold ${hotkey})`} aria-label="Microphone">
        <svg viewBox="0 0 24 24" width="18" height="18" aria-hidden="true"
          ><path fill="currentColor" d="M12 14a3 3 0 0 0 3-3V5a3 3 0 0 0-6 0v6a3 3 0 0 0 3 3Zm5-3a5 5 0 0 1-10 0H5a7 7 0 0 0 6 6.92V21h2v-3.08A7 7 0 0 0 19 11h-2Z" /></svg
        >
      </button>
      {#if tasks.length && view === "feed"}
        <button class="icon" onclick={clearHistory} title="Clear history" aria-label="Clear history">
          <svg viewBox="0 0 24 24" width="17" height="17" aria-hidden="true"
            ><path fill="currentColor" d="M9 3h6l1 2h4v2H4V5h4l1-2Zm-3 6h12l-.8 11.1A2 2 0 0 1 15.2 22H8.8a2 2 0 0 1-2-1.9L6 9Zm4 2v8h1.5v-8H10Zm2.5 0v8H14v-8h-1.5Z" /></svg
          >
        </button>
      {/if}
      <button class="icon" class:active={view === "settings"} onclick={() => (view === "settings" ? (view = "feed") : openSettings())} title="Settings — choose your AI model" aria-label="Settings">
        <svg viewBox="0 0 24 24" width="18" height="18" aria-hidden="true"
          ><path fill="currentColor" d="M19.4 13a7.5 7.5 0 0 0 0-2l2-1.6-2-3.4-2.4 1a7.6 7.6 0 0 0-1.7-1L15 3.5h-4l-.4 2.5a7.6 7.6 0 0 0-1.7 1l-2.4-1-2 3.4L6.6 11a7.5 7.5 0 0 0 0 2l-2 1.6 2 3.4 2.4-1c.5.4 1.1.7 1.7 1l.4 2.5h4l.4-2.5c.6-.3 1.2-.6 1.7-1l2.4 1 2-3.4-2.1-1.6ZM13 15.5a3.5 3.5 0 1 1 0-7 3.5 3.5 0 0 1 0 7Z" transform="translate(-1 0)" /></svg
        >
      </button>
    </header>

    {#if voice === "listening"}
      <div class="meter"><span style="transform: scaleX({0.04 + level * 0.96})"></span></div>
    {/if}

    {#if confirmQ}
      <div class="confirm" role="alertdialog" aria-label="Confirm action">
        <div class="q"><span class="shield" aria-hidden="true">!</span><span>{confirmQ.question}</span></div>
        {#if confirmNote}<div class="note">{confirmNote}</div>{/if}
        <div class="actions">
          <button class="ghost" onclick={() => answer(false)}>No <kbd>N</kbd></button>
          <button class="primary" onclick={() => answer(true)}>Yes, do it <kbd>Y</kbd></button>
        </div>
      </div>
    {/if}

    {#if view === "settings"}
      <!-- ─────────────── settings ─────────────── -->
      <section class="settings">
        <h2>AI model</h2>
        <div class="presets">
          {#each PRESETS as p}
            <button class="preset" class:on={form.preset === p.id} onclick={() => pickPreset(p)}>
              <span class="name">{p.label}</span>
              <span class="hint">{p.hint}</span>
              {#if p.needsKey && saved?.has_key?.[p.id]}<span class="keyed" title="API key saved">●</span>{/if}
            </button>
          {/each}
        </div>

        {#if preset.editableBase}
          <label class="field">
            <span>Server address</span>
            <input class="text" bind:value={form.base_url} placeholder={preset.base || "https://your-server/v1"} spellcheck="false" />
          </label>
        {/if}

        {#if preset.needsKey || preset.id === "custom"}
          <label class="field">
            <span>API key {preset.id === "custom" ? "(if your server needs one)" : ""}</span>
            <input
              class="text"
              type="password"
              bind:value={form.api_key}
              placeholder={hasKey ? "Saved in Windows Credential Manager — leave empty to keep" : "Paste your key"}
              autocomplete="off"
            />
            {#if hasKey}<button class="link" onclick={() => saveSettings(true)}>Remove saved key</button>{/if}
          </label>
        {/if}

        <label class="field">
          <span>Model</span>
          <div class="row">
            <input class="text" list="model-list" bind:value={form.model} placeholder="Choose or type a model name" spellcheck="false" />
            <datalist id="model-list">
              {#each models as m}<option value={m}></option>{/each}
            </datalist>
            <button class="ghost" onclick={() => loadModels(true)} disabled={busyProbe}>Load list</button>
            <button class="ghost" onclick={testModel} disabled={busyProbe}>Test</button>
          </div>
        </label>

        {#if preset.id === "anthropic"}
          <label class="field">
            <span>Thinking effort</span>
            <select class="text" bind:value={form.effort}>
              <option value="">Model default</option>
              <option value="low">Low — fastest replies</option>
              <option value="medium">Medium</option>
              <option value="high">High — most careful</option>
            </select>
          </label>
        {/if}

        {#if preset.provider !== "ollama" && preset.id !== "lmstudio"}
          <p class="fine">Cloud models receive your commands and the text of app windows Agya reads for a task.</p>
        {/if}

        <h2>Voice</h2>
        <label class="toggle">
          <input type="checkbox" bind:checked={form.wake_word} />
          <span><b>“Hey Agya” / “Hey AG”</b> — listen hands-free. The mic stays on; everything runs on this PC.</span>
        </label>
        <label class="toggle">
          <input type="checkbox" bind:checked={form.speak_replies} />
          <span><b>Speak replies</b> when you asked by voice.</span>
        </label>

        <footer class="settings-foot">
          {#if probeMsg}<span class="msg" class:bad={!probeMsg.ok}>{probeMsg.text}</span>{/if}
          <button class="primary" onclick={() => saveSettings(false)} disabled={saving}>{saving ? "Saving…" : "Save & use"}</button>
        </footer>
      </section>
    {:else}
      <!-- ─────────────── task feed ─────────────── -->
      <div class="feed" bind:this={feedEl}>
        {#if !tasks.length}
          <div class="empty">
            <p>Try <q>open Spotify</q>, <q>volume 30</q> or <q>open Notepad and write a shopping list</q>.</p>
            <p class="sub">{status?.brain.wake_word ? "Or just say “Hey Agya”." : `Hold ${hotkey} to talk.`}</p>
          </div>
        {/if}
        {#each tasks as t (t.id)}
          <article class="task {t.status}">
            <div class="cmd">
              <span class="src" title={t.source === "voice" ? "Spoken" : "Typed"}>{t.source === "voice" ? "🎙" : "›"}</span>
              <span>{t.command}</span>
            </div>
            {#if t.steps.length}
              <ol class="steps">
                {#each t.steps as s}<li>{s}</li>{/each}
              </ol>
            {/if}
            {#if t.status === "running"}
              <div class="working"><span class="spinner"></span>Working on it…</div>
            {:else}
              <p class="result">{t.result}</p>
            {/if}
            <div class="meta">{[t.kind === "instant" ? "Instant" : "AI", elapsed(t)].filter(Boolean).join("  ·  ")}</div>
          </article>
        {/each}
      </div>
    {/if}

    <footer class="status">
      <span class="dot" class:ok={status?.brain.ready && !status?.brain.model_error} class:warn={status && (!status.brain.ready || !!status.brain.model_error)}></span>
      <span class="model" title={status?.brain.model_error || ""}>
        {#if status}
          {status.brain.model_error ? "Model needs setup — open settings" : status.brain.ready ? status.brain.model : statusNote || "Starting…"}
        {:else}{statusNote || "…"}{/if}
      </span>
      {#if status?.brain.wake_word}<span class="pill">Hey Agya on</span>{/if}
      <span class="hint">Hold <b>{hotkey}</b> to talk · Esc {voice === "listening" ? "cancel" : running ? "stop" : view === "settings" ? "back" : "hide"}</span>
    </footer>
  </main>
{/if}

<style>
  :global(html),
  :global(body) {
    margin: 0;
    background: transparent;
    overflow: hidden;
    font-family: "Inter Variable", "Segoe UI Variable Text", "Segoe UI", system-ui, sans-serif;
    font-feature-settings: "cv11", "ss01", "ss03";
    -webkit-font-smoothing: antialiased;
    user-select: none;
  }

  /* Brand: #111111 · white · coral #FF5A36 (from the Agya logo) */
  :global(:root) {
    --bg: #121212;
    --panel: rgba(255, 255, 255, 0.035);
    --fg: #f5f5f5;
    --fg2: #c9c9c9;
    --muted: #8a8a8a;
    --line: rgba(255, 255, 255, 0.08);
    --coral: #ff5a36;
    --ok: #3ecf8e;
    --err: #ff7a5c;
  }

  /* ───────────── bar ───────────── */
  .bar {
    box-sizing: border-box;
    margin: 10px;
    height: calc(100vh - 20px);
    display: flex;
    flex-direction: column;
    background: var(--bg);
    color: var(--fg);
    border: 1px solid var(--line);
    border-radius: 18px;
    box-shadow: 0 18px 50px rgba(0, 0, 0, 0.5);
    overflow: hidden;
    animation: grow 0.18s ease-out;
    transition: border-color 0.15s;
  }
  .bar.listening {
    border-color: color-mix(in srgb, var(--coral) 60%, transparent);
  }

  header {
    display: flex;
    align-items: center;
    gap: 12px;
    padding: 14px 14px 14px 16px;
    border-bottom: 1px solid var(--line);
  }
  .logo {
    width: 34px;
    height: 34px;
    flex: none;
    border-radius: 9px;
    box-shadow: 0 0 0 1px var(--line);
  }
  .logo.busy {
    animation: pulse 1.1s ease-in-out infinite;
  }
  header input {
    flex: 1;
    min-width: 0;
    background: transparent;
    border: none;
    outline: none;
    color: var(--fg);
    font: inherit;
    font-size: 17px;
    font-weight: 450;
    letter-spacing: -0.01em;
  }
  header input::placeholder {
    color: var(--muted);
    font-weight: 400;
  }
  .bar.listening header input::placeholder {
    color: var(--coral);
  }

  .icon {
    --level: 0;
    width: 36px;
    height: 36px;
    flex: none;
    display: grid;
    place-items: center;
    border-radius: 50%;
    border: 1px solid var(--line);
    background: transparent;
    color: var(--muted);
    cursor: pointer;
    transition: background 0.15s, color 0.15s, box-shadow 0.08s;
  }
  .icon:hover,
  .icon.active {
    color: var(--fg);
    background: rgba(255, 255, 255, 0.07);
  }
  .mic.listening {
    background: var(--coral);
    border-color: var(--coral);
    color: white;
    box-shadow: 0 0 0 calc(3px + var(--level) * 9px) color-mix(in srgb, var(--coral) 28%, transparent);
  }
  .mic.transcribing {
    color: var(--coral);
    animation: pulse 0.9s ease-in-out infinite;
  }

  .meter {
    height: 2px;
    margin: 0 16px;
    background: var(--line);
    border-radius: 2px;
    overflow: hidden;
  }
  .meter span {
    display: block;
    height: 100%;
    background: var(--coral);
    transform-origin: left;
    transition: transform 0.08s linear;
  }

  /* ───────────── task feed ───────────── */
  .feed {
    flex: 1;
    overflow-y: auto;
    padding: 6px 20px 18px;
    user-select: text;
    scrollbar-width: thin;
    scrollbar-color: rgba(255, 255, 255, 0.15) transparent;
  }
  .empty {
    padding: 28px 4px 8px;
    color: var(--muted);
    font-size: 14px;
    line-height: 1.6;
  }
  .empty p {
    margin: 0;
  }
  .empty q {
    color: var(--fg2);
  }
  .empty .sub {
    margin-top: 6px;
    font-size: 13px;
  }
  .task {
    padding: 16px 0 14px;
    border-bottom: 1px solid var(--line);
  }
  .task:last-child {
    border-bottom: none;
  }
  .cmd {
    display: flex;
    gap: 10px;
    align-items: baseline;
    font-size: 14.5px;
    font-weight: 600;
    letter-spacing: -0.005em;
    color: var(--fg);
  }
  .src {
    flex: none;
    width: 16px;
    color: var(--muted);
    font-weight: 500;
    font-size: 13px;
  }
  .steps {
    list-style: none;
    margin: 10px 0 0 26px;
    padding: 0 0 0 14px;
    border-left: 1px solid var(--line);
    display: flex;
    flex-direction: column;
    gap: 5px;
  }
  .steps li {
    position: relative;
    font-size: 12.5px;
    color: var(--muted);
    line-height: 1.45;
  }
  .steps li::before {
    content: "";
    position: absolute;
    left: -17.5px;
    top: 6px;
    width: 6px;
    height: 6px;
    border-radius: 50%;
    background: #3a3a3a;
  }
  .result {
    margin: 10px 0 0 26px;
    font-size: 14px;
    line-height: 1.6;
    color: var(--fg2);
  }
  .task.error .result {
    color: var(--err);
  }
  .working {
    display: flex;
    align-items: center;
    gap: 9px;
    margin: 10px 0 0 26px;
    font-size: 13.5px;
    color: var(--coral);
  }
  .spinner {
    width: 12px;
    height: 12px;
    border-radius: 50%;
    border: 2px solid color-mix(in srgb, var(--coral) 25%, transparent);
    border-top-color: var(--coral);
    animation: spin 0.8s linear infinite;
  }
  .meta {
    margin: 8px 0 0 26px;
    font-size: 11px;
    font-weight: 500;
    letter-spacing: 0.02em;
    color: #5f5f5f;
    white-space: pre;
  }
  .task.done .meta {
    color: color-mix(in srgb, var(--ok) 70%, #5f5f5f);
  }

  /* ───────────── confirmation ───────────── */
  .confirm {
    margin: 14px 16px 2px;
    padding: 14px 16px;
    border: 1px solid color-mix(in srgb, var(--coral) 55%, transparent);
    background: color-mix(in srgb, var(--coral) 9%, transparent);
    border-radius: 14px;
    font-size: 14px;
    line-height: 1.55;
    white-space: pre-line;
  }
  .confirm .q {
    display: flex;
    gap: 12px;
    align-items: flex-start;
  }
  .shield {
    flex: none;
    width: 20px;
    height: 20px;
    display: grid;
    place-items: center;
    border-radius: 50%;
    background: var(--coral);
    color: white;
    font-weight: 700;
    font-size: 12px;
    margin-top: 1px;
  }
  .confirm .note {
    margin: 6px 0 0 32px;
    color: var(--muted);
    font-size: 12.5px;
  }
  .confirm .actions {
    display: flex;
    justify-content: flex-end;
    gap: 8px;
    margin-top: 12px;
  }

  /* ───────────── buttons & fields ───────────── */
  button.primary,
  button.ghost {
    font: inherit;
    font-size: 13px;
    font-weight: 550;
    padding: 7px 14px;
    border-radius: 9px;
    cursor: pointer;
    white-space: nowrap;
  }
  button.primary {
    background: var(--coral);
    border: 1px solid var(--coral);
    color: white;
  }
  button.ghost {
    background: transparent;
    border: 1px solid var(--line);
    color: var(--fg2);
  }
  button.ghost:hover {
    background: rgba(255, 255, 255, 0.06);
  }
  button:disabled {
    opacity: 0.5;
    cursor: default;
  }
  kbd {
    margin-left: 5px;
    padding: 0 4px;
    font: inherit;
    font-size: 10.5px;
    border: 1px solid rgba(255, 255, 255, 0.3);
    border-radius: 4px;
    opacity: 0.8;
  }

  .settings {
    flex: 1;
    overflow-y: auto;
    padding: 6px 20px 16px;
    font-size: 13.5px;
    scrollbar-width: thin;
    scrollbar-color: rgba(255, 255, 255, 0.15) transparent;
  }
  .settings h2 {
    margin: 18px 0 10px;
    font-size: 11px;
    font-weight: 600;
    text-transform: uppercase;
    letter-spacing: 0.08em;
    color: var(--muted);
  }
  .presets {
    display: grid;
    grid-template-columns: repeat(4, 1fr);
    gap: 8px;
  }
  .preset {
    position: relative;
    text-align: left;
    padding: 9px 10px;
    border-radius: 10px;
    border: 1px solid var(--line);
    background: var(--panel);
    color: var(--fg);
    font: inherit;
    cursor: pointer;
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    gap: 2px;
  }
  .preset:hover {
    border-color: rgba(255, 255, 255, 0.18);
  }
  .preset.on {
    border-color: var(--coral);
    background: color-mix(in srgb, var(--coral) 10%, transparent);
  }
  .preset .name {
    font-size: 13px;
    font-weight: 600;
  }
  .preset .hint {
    margin-left: 0; /* not the footer's right-aligned .hint */
    font-size: 11px;
    color: var(--muted);
  }
  .keyed {
    position: absolute;
    top: 6px;
    right: 8px;
    font-size: 8px;
    color: var(--ok);
  }
  .field {
    display: flex;
    flex-direction: column;
    gap: 6px;
    margin-top: 14px;
  }
  .field > span {
    font-size: 12px;
    font-weight: 550;
    color: var(--fg2);
  }
  .row {
    display: flex;
    gap: 8px;
  }
  .text {
    flex: 1;
    min-width: 0;
    box-sizing: border-box;
    padding: 8px 11px;
    border-radius: 9px;
    border: 1px solid var(--line);
    background: rgba(255, 255, 255, 0.04);
    color: var(--fg);
    font: inherit;
    font-size: 13.5px;
    outline: none;
    user-select: text;
  }
  .text:focus {
    border-color: color-mix(in srgb, var(--coral) 60%, transparent);
  }
  select.text option {
    background: #1b1b1b;
  }
  .link {
    align-self: flex-start;
    background: none;
    border: none;
    padding: 0;
    color: var(--muted);
    font: inherit;
    font-size: 12px;
    text-decoration: underline;
    cursor: pointer;
  }
  .fine {
    margin: 12px 0 0;
    font-size: 12px;
    color: var(--muted);
    line-height: 1.5;
  }
  .toggle {
    display: flex;
    gap: 10px;
    align-items: flex-start;
    margin-top: 10px;
    font-size: 13px;
    color: var(--fg2);
    line-height: 1.5;
    cursor: pointer;
  }
  .toggle input {
    margin-top: 3px;
    accent-color: var(--coral);
  }
  .toggle b {
    color: var(--fg);
    font-weight: 600;
  }
  .settings-foot {
    display: flex;
    align-items: center;
    justify-content: flex-end;
    gap: 12px;
    margin-top: 20px;
  }
  .msg {
    margin-right: auto;
    font-size: 12.5px;
    color: var(--ok);
  }
  .msg.bad {
    color: var(--err);
  }

  /* ───────────── status footer ───────────── */
  footer.status {
    display: flex;
    align-items: center;
    gap: 9px;
    border-top: 1px solid var(--line);
    padding: 9px 16px;
    font-size: 11.5px;
    color: var(--muted);
  }
  .model {
    max-width: 230px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .pill {
    padding: 1px 7px;
    border-radius: 99px;
    border: 1px solid color-mix(in srgb, var(--coral) 45%, transparent);
    color: var(--coral);
    font-size: 10.5px;
    font-weight: 550;
  }
  footer.status b {
    color: var(--fg2);
    font-weight: 600;
  }
  .hint {
    margin-left: auto;
  }
  .dot {
    width: 7px;
    height: 7px;
    border-radius: 50%;
    background: var(--muted);
    flex: none;
  }
  .dot.ok {
    background: var(--ok);
  }
  .dot.warn {
    background: #f5c04f;
  }

  /* ───────────── bubble ───────────── */
  /* A fixed 72×72 box at the top-left = exactly the bubble window (see BUBBLE in lib.rs).
     Not "100vw": WebView2 keeps a wider layout viewport than such a tiny window, so
     centring on it pushed the circle off the window's right edge (it looked cut off). */
  .bubble-wrap {
    overflow: hidden;
    position: fixed;
    left: 0;
    top: 0;
    width: 72px;
    height: 72px;
    display: grid;
    place-items: center;
  }
  /* With a note, the window is 300 px wide (BUBBLE_WIDE in lib.rs) and the circle stays at the right. */
  .bubble-wrap.wide {
    left: 228px;
  }
  .bubble-note {
    position: fixed;
    left: 6px;
    top: 13px;
    width: 216px;
    height: 46px;
    box-sizing: border-box;
    display: flex;
    align-items: center;
    gap: 9px;
    padding: 0 12px 0 10px;
    border-radius: 23px;
    background: #141414;
    border: 1px solid rgba(255, 255, 255, 0.09);
    box-shadow: 0 4px 14px rgba(0, 0, 0, 0.4);
    color: var(--fg);
    animation: note-in 0.25s ease-out;
  }
  .note-icon {
    flex: none;
    width: 22px;
    height: 22px;
    display: grid;
    place-items: center;
    border-radius: 50%;
    background: var(--ok);
    color: #0d0d0d;
    font: 800 12px/1 "Inter Variable", sans-serif;
  }
  .bubble-note.err .note-icon {
    background: var(--err);
  }
  .note-text {
    display: flex;
    flex-direction: column;
    gap: 2px;
    min-width: 0;
  }
  .note-text b {
    font: 600 13.5px/1.15 "Inter Variable", sans-serif;
    white-space: nowrap;
  }
  .note-text small {
    font: 500 11px/1.2 "Inter Variable", sans-serif;
    color: var(--muted);
    white-space: nowrap;
  }
  @keyframes note-in {
    from {
      opacity: 0;
      transform: translateX(14px);
    }
  }
  .bubble {
    --level: 0;
    position: relative;
    width: 58px;
    height: 58px;
    padding: 0;
    border: none;
    margin: 0;
    border-radius: 50%;
    background: #111;
    box-shadow: 0 2px 8px rgba(0, 0, 0, 0.35);
    cursor: pointer;
    animation: pop-in 0.22s ease-out;
  }
  .ring {
    position: absolute;
    inset: 0;
    width: 100%;
    height: 100%;
    transform: rotate(-90deg);
  }
  .ring circle {
    fill: none;
    stroke-width: 5;
  }
  .ring .track {
    stroke: color-mix(in srgb, var(--coral) 22%, #1c1c1c);
  }
  .ring .arc {
    stroke: var(--coral);
    stroke-linecap: round;
    stroke-dasharray: 0 100;
    transition: stroke-dasharray 0.4s ease, stroke 0.3s;
  }
  .core {
    position: absolute;
    inset: 7px;
    width: 44px;
    height: 44px;
    border-radius: 50%;
    object-fit: cover;
    box-shadow: 0 3px 10px rgba(0, 0, 0, 0.45);
  }
  /* working: a coral arc chasing round the circle */
  .bubble.st-working .ring {
    animation: spin 1.1s linear infinite;
  }
  .bubble.st-working .ring .arc {
    stroke-dasharray: 28 72;
  }
  /* follow-up: a slower circling arc while Agya waits for your next task */
  .bubble.st-followup .ring {
    animation: spin 2.2s linear infinite;
  }
  .bubble.st-followup .ring .arc {
    stroke-dasharray: 40 60;
  }
  /* listening: full coral ring that breathes with your voice */
  .bubble.st-listening .ring .arc {
    stroke-dasharray: 100 0;
  }
  .bubble.st-listening .core {
    box-shadow: 0 0 0 calc(1px + var(--level) * 4px) color-mix(in srgb, var(--coral) 35%, transparent), 0 3px 10px rgba(0, 0, 0, 0.45);
  }
  .bubble.st-done .ring .arc {
    stroke: var(--ok);
    stroke-dasharray: 100 0;
  }
  .bubble.st-error .ring .arc {
    stroke: var(--err);
    stroke-dasharray: 100 0;
  }
  .bubble:hover .core {
    transform: scale(1.04);
    transition: transform 0.15s;
  }
  .badge {
    position: absolute;
    right: -2px;
    bottom: -2px;
    min-width: 17px;
    height: 17px;
    padding: 0 3px;
    box-sizing: border-box;
    display: grid;
    place-items: center;
    border-radius: 99px;
    font: 700 9.5px/1 "Inter Variable", sans-serif;
    color: white;
    border: 2px solid #111;
  }
  .badge.ok {
    background: var(--ok);
  }
  .badge.err {
    background: var(--err);
  }
  .badge.count {
    background: #2a2a2a;
    color: var(--fg2);
  }

  @keyframes spin {
    to {
      transform: rotate(270deg);
    }
  }
  .spinner {
    animation-name: spin-full;
  }
  @keyframes spin-full {
    to {
      transform: rotate(360deg);
    }
  }
  @keyframes pulse {
    50% {
      opacity: 0.55;
      transform: scale(0.94);
    }
  }
  @keyframes grow {
    from {
      opacity: 0;
      transform: scale(0.97);
    }
  }
  /* grows in from small: never larger than its window, so it can't look cut off */
  @keyframes pop-in {
    from {
      opacity: 0;
      transform: scale(0.6);
    }
  }
</style>
