<script lang="ts">
  import { invoke } from "@tauri-apps/api/core";
  import { listen } from "@tauri-apps/api/event";
  import { onMount, tick } from "svelte";

  type Entry = {
    id: number;
    who: "you" | "agya";
    text: string;
    mode?: "instant" | "brain" | "error";
    ms?: number;
    requestId?: string;
    steps?: string[];
    pending?: boolean;
    voice?: boolean; // came from push-to-talk → answer out loud
  };
  type SubmitResult = { mode: "instant" | "instant_error" | "brain"; text: string; request_id: string | null; ms: number };
  type AgyaEvent = {
    kind: "progress" | "final" | "error" | "status" | "voice_error";
    request_id: string | null;
    text: string;
  };
  type Transcript = { text: string; reason: "ok" | "silence" | "too_short" | "cancelled"; ms?: number };
  type Status = { apps: number; hotkey: string; brain: { running: boolean; ready: boolean; model: string } };
  type VoiceState = "idle" | "listening" | "transcribing";

  let input = $state<HTMLInputElement>();
  let logEl = $state<HTMLDivElement>();
  let text = $state("");
  let entries = $state<Entry[]>([]);
  let status = $state<Status | null>(null);
  let statusNote = $state("");
  let voice = $state<VoiceState>("idle");
  let level = $state(0);
  let history: string[] = [];
  let historyPos = -1;
  let nextId = 1;
  let hideTimer: ReturnType<typeof setTimeout> | undefined;

  const busy = $derived(entries.some((e) => e.pending));
  const hotkey = $derived(status?.hotkey ?? "Ctrl+Alt+J");
  const placeholder = $derived(
    voice === "listening"
      ? "Listening… release to send"
      : voice === "transcribing"
        ? "Transcribing…"
        : `Type, or hold ${hotkey} and speak`,
  );

  async function refreshStatus() {
    try {
      status = await invoke<Status>("status");
    } catch {
      /* not running inside Tauri (e.g. plain `npm run dev`) */
    }
  }

  async function scrollDown() {
    await tick();
    logEl?.scrollTo({ top: logEl.scrollHeight, behavior: "smooth" });
  }

  function push(e: Omit<Entry, "id">) {
    entries.push({ ...e, id: nextId++ });
    if (entries.length > 40) entries.splice(0, entries.length - 40);
    scrollDown();
  }

  function hideSoon(ms = 1400) {
    clearTimeout(hideTimer);
    hideTimer = setTimeout(() => invoke("hide_bar"), ms);
  }

  function say(t: string) {
    if (t) invoke("speak", { text: t });
  }

  async function run(t: string, fromVoice = false) {
    t = t.trim();
    if (!t) return;
    clearTimeout(hideTimer);
    history.unshift(t);
    historyPos = -1;
    push({ who: "you", text: t, voice: fromVoice });
    try {
      const r = await invoke<SubmitResult>("submit", { text: t });
      if (r.mode === "brain") {
        push({ who: "agya", text: "", mode: "brain", requestId: r.request_id ?? undefined, steps: [], pending: true, voice: fromVoice });
      } else {
        const ok = r.mode === "instant";
        push({ who: "agya", text: r.text, mode: ok ? "instant" : "error", ms: r.ms, voice: fromVoice });
        if (fromVoice) say(r.text);
        if (ok) hideSoon(fromVoice ? 2200 : 1400);
      }
    } catch (err) {
      push({ who: "agya", text: String(err), mode: "error" });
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

  function cancel() {
    const e = entries.findLast((x) => x.pending && x.requestId);
    if (e?.requestId) invoke("cancel", { requestId: e.requestId });
  }

  function onKey(ev: KeyboardEvent) {
    if (ev.key === "Enter") submitTyped();
    else if (ev.key === "Escape") {
      if (voice === "listening") {
        invoke("listen", { action: "cancel" });
        voice = "idle";
      } else if (busy) cancel();
      else {
        invoke("stop_speaking");
        invoke("hide_bar");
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
          push({ who: "agya", text: p.text, mode: "error" });
          return;
        }
        const e = entries.find((x) => x.requestId === p.request_id);
        if (!e) return;
        if (p.kind === "progress") e.steps?.push(p.text);
        else {
          e.text = p.text;
          e.pending = false;
          if (p.kind === "error") e.mode = "error";
          if (e.voice) say(p.text);
        }
        scrollDown();
      }),
      listen<VoiceState>("agya-voice", ({ payload }) => {
        voice = payload;
        clearTimeout(hideTimer);
        if (payload === "listening") level = 0;
      }),
      listen<number>("agya-level", ({ payload }) => {
        // smooth, and scale typical speech (~0.01–0.2 RMS) into 0..1
        level = level * 0.5 + Math.min(1, Math.sqrt(payload) * 2.2) * 0.5;
      }),
      listen<Transcript>("agya-transcript", ({ payload: t }) => {
        voice = "idle";
        level = 0;
        if (t.reason === "ok" && t.text) run(t.text, true);
        else if (t.reason === "silence") push({ who: "agya", text: "I didn't catch that — try again?", mode: "error" });
      }),
      listen("bar-shown", () => {
        clearTimeout(hideTimer);
        input?.focus();
        input?.select();
        refreshStatus();
      }),
    ];
    refreshStatus();
    input?.focus();
    return () => unlisten.forEach((u) => u.then((f) => f()));
  });
</script>

<main class="bar" class:listening={voice === "listening"}>
  <div class="row">
    <img class="logo" class:busy={busy || voice === "transcribing"} src="/agya-logo.svg" alt="Agya" />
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
    <button
      class="mic {voice}"
      style="--level: {level}"
      onclick={toggleMic}
      title={voice === "listening" ? "Stop and send" : "Click to talk (or hold " + hotkey + ")"}
      aria-label="Microphone"
    >
      <svg viewBox="0 0 24 24" width="18" height="18" aria-hidden="true">
        <path
          fill="currentColor"
          d="M12 14a3 3 0 0 0 3-3V5a3 3 0 0 0-6 0v6a3 3 0 0 0 3 3Zm5-3a5 5 0 0 1-10 0H5a7 7 0 0 0 6 6.92V21h2v-3.08A7 7 0 0 0 19 11h-2Z"
        />
      </svg>
    </button>
  </div>

  {#if voice === "listening"}
    <div class="meter"><span style="transform: scaleX({0.04 + level * 0.96})"></span></div>
  {/if}

  {#if entries.length}
    <div class="log" bind:this={logEl}>
      {#each entries as e (e.id)}
        <div class="entry {e.who} {e.mode ?? ''}">
          {#if e.who === "you"}
            <span class="text">{#if e.voice}<span class="said">🎙</span>{/if}{e.text}</span>
          {:else}
            {#each e.steps ?? [] as s}
              <div class="step">→ {s}</div>
            {/each}
            {#if e.pending}
              <span class="thinking">Thinking<span class="dots"></span></span>
            {:else}
              <span class="text">{e.text}</span>
            {/if}
            <span class="badge">
              {#if e.mode === "instant"}instant · {e.ms} ms{:else if e.mode === "brain"}LLM{:else if e.mode === "error"}!{/if}
            </span>
          {/if}
        </div>
      {/each}
    </div>
  {/if}

  <footer>
    <span class="dot" class:ok={status?.brain.ready} class:warn={status && !status.brain.ready}></span>
    {#if status}
      {status.brain.ready ? status.brain.model : statusNote || "Starting brain…"} · {status.apps} apps
    {:else}
      {statusNote || "…"}
    {/if}
    <span class="hint">Hold <b>{hotkey}</b> to talk · Enter run · Esc {voice === "listening" ? "cancel" : busy ? "stop" : "hide"}</span>
  </footer>
</main>

<style>
  :global(html),
  :global(body) {
    margin: 0;
    background: transparent;
    overflow: hidden;
    font-family: "Segoe UI Variable Text", "Segoe UI", system-ui, sans-serif;
    user-select: none;
  }

  /* Brand: #111111 + white + coral #FF5A36 (from the Agya logo) */
  .bar {
    --bg: rgba(17, 17, 17, 0.97);
    --fg: #f4f4f4;
    --muted: #8e8e8e;
    --line: rgba(255, 255, 255, 0.08);
    --coral: #ff5a36;
    --ok: #4fd18b;
    --err: #ff8a70;
    box-sizing: border-box;
    margin: 10px;
    max-height: calc(100vh - 20px);
    display: flex;
    flex-direction: column;
    background: var(--bg);
    color: var(--fg);
    border: 1px solid var(--line);
    border-radius: 16px;
    box-shadow: 0 14px 44px rgba(0, 0, 0, 0.5);
    overflow: hidden;
    transition: border-color 0.15s;
  }
  .bar.listening {
    border-color: color-mix(in srgb, var(--coral) 60%, transparent);
  }

  .row {
    display: flex;
    align-items: center;
    gap: 12px;
    padding: 12px 12px 12px 12px;
  }

  .logo {
    width: 36px;
    height: 36px;
    flex: none;
    border-radius: 9px;
    box-shadow: 0 0 0 1px var(--line);
  }
  .logo.busy {
    animation: pulse 1.1s ease-in-out infinite;
  }

  input {
    flex: 1;
    min-width: 0;
    background: transparent;
    border: none;
    outline: none;
    color: var(--fg);
    font-size: 18px;
    font-family: inherit;
  }
  input::placeholder {
    color: var(--muted);
  }
  .bar.listening input::placeholder {
    color: var(--coral);
  }

  .mic {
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
    transition:
      background 0.15s,
      color 0.15s,
      box-shadow 0.08s;
  }
  .mic:hover {
    color: var(--fg);
    background: rgba(255, 255, 255, 0.06);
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
    margin: -2px 14px 6px;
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

  .log {
    border-top: 1px solid var(--line);
    padding: 8px 14px;
    overflow-y: auto;
    display: flex;
    flex-direction: column;
    gap: 6px;
    user-select: text;
  }

  .entry {
    font-size: 14px;
    line-height: 1.4;
    position: relative;
    padding-right: 90px;
  }
  .entry.you {
    color: var(--muted);
  }
  .entry.you::before {
    content: "› ";
  }
  .said {
    margin-right: 4px;
    font-size: 12px;
  }
  .entry.error .text {
    color: var(--err);
  }
  .step {
    color: var(--muted);
    font-size: 12.5px;
  }
  .badge {
    position: absolute;
    right: 0;
    top: 1px;
    font-size: 11px;
    color: var(--muted);
  }
  .entry.instant .badge {
    color: var(--ok);
  }
  .thinking {
    color: var(--coral);
  }
  .dots::after {
    content: "";
    animation: dots 1.2s steps(4) infinite;
  }

  footer {
    display: flex;
    align-items: center;
    gap: 8px;
    border-top: 1px solid var(--line);
    padding: 6px 14px;
    font-size: 11.5px;
    color: var(--muted);
  }
  footer b {
    color: var(--fg);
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
  }
  .dot.ok {
    background: var(--ok);
  }
  .dot.warn {
    background: #f5c04f;
  }

  @keyframes pulse {
    50% {
      opacity: 0.55;
      transform: scale(0.94);
    }
  }
  @keyframes dots {
    0% {
      content: "";
    }
    25% {
      content: ".";
    }
    50% {
      content: "..";
    }
    75% {
      content: "...";
    }
  }
</style>
