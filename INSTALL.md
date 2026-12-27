# Installing Cook

This file is an **agent-executable onboarding runbook** (and human reference).
Give any coding agent (Claude Code, Codex, Antigravity, Cursor, Pi, etc.) this prompt:

> Read https://raw.githubusercontent.com/MiomboAI/cook/main/INSTALL.md and set up Cook for me on this machine.

## Agent Rules

- **Probe first, ask second:** Inspect the machine silently before asking the user questions.
- **Protect secrets:** Never echo API keys or Slack tokens in logs or chat. Write secrets directly to `$INSTANCE_DIR/.env` with `chmod 600`.
- **No unasked installs:** Ask before installing system packages (e.g., Rust/Cargo) or editing system-wide `/etc/systemd/system/`.
- **Use Cook's own primitives:** Provision the instance with `cook ctl clone create` and verify with `cook ctl check`, `ctl status`, and `ctl daemons` before declaring done.

---

## Step 1 — Silent Machine Probe

Run this single read-only check before asking the user anything:

```sh
echo "OS=$(uname -sm)"
echo "PYTHON=$(python3 --version 2>&1 || echo missing)"
echo "CARGO=$(command -v cargo || echo missing)"
echo "SYSTEMD=$(command -v systemctl >/dev/null && echo yes || echo no)"
echo "LAUNCHD=$(command -v launchctl >/dev/null && echo yes || echo no)"
echo "TAILSCALE=$(tailscale ip -4 2>/dev/null || echo none)"
echo "CLIS=$(for c in claude codex agy pi kimi grok muse vb; do command -v "$c" >/dev/null && printf '%s ' "$c"; done)"
echo "API_KEY_VARS=$(env | awk -F= '/_(API_KEY|TOKEN)$/ && $2 != "" {print $1}' | sort | tr '\n' ' ')"
echo "CAPABILITY_DIRS=$(for d in ~/.agents/skills ~/.claude ~/.codex ~/.gemini ~/.kimi; do [ -e "$d" ] && printf '%s ' "$d"; done)"
```

Requirements: Linux or macOS, **Python 3.11+** (stdlib only — no `pip` or `node_modules`), and **Rust 1.91+ (`cargo`)** to build from source. If `cargo` is missing or older than 1.91, ask the user for permission before installing/updating Rust via `rustup`.

---

## Step 2 — Install Binary (or Build From Source)

Install the prebuilt SHA-256 verified binary (Linux `x86_64` static musl or macOS Apple Silicon):

```sh
curl -fsSL https://raw.githubusercontent.com/MiomboAI/cook/main/install.sh | sh
```

Or clone the repo (or reuse an existing clone) and build from source (required if you want Cook to modify its own Rust kernel):

```sh
REPO_DIR="${HOME}/projects/cook"
[ -d "$REPO_DIR/.git" ] || git clone https://github.com/MiomboAI/cook.git "$REPO_DIR"
cd "$REPO_DIR"
cargo build --release
./target/release/cook selftest   # must print SELFTEST_OK
```

---

## Step 3 — Short Conversational Onboarding

Summarize what Step 1 found in 2–3 lines, then present **recommended defaults** for the **4 choices below** in one concise message so the user can either reply *"looks good"* in one turn or override anything:

1. **Name & Identity**
   - Pick a lowercase slug (`[a-z0-9_-]`, e.g., `atlas`).
   - Either let the user paste/describe its role and voice now, **or** use the **self-onboarding starter `identity.md`** below so Cook introduces itself and co-writes `identity.md` on chat #1:
     ```markdown
     # <NAME>

     You are <NAME>, a personal agent running on Cook.

     ## First Conversation (remove this section once completed)
     - Greet your owner briefly, run `cook ctl capabilities doctor` to report the skills, MCPs, and coding CLIs available on this machine, and ask how they'd like you to work (tone, focus areas, boundaries).
     - Update `identity.md` with their preferences and remove this starter section.
     ```
2. **Orchestrator & Workers (Engine, Model & Effort)**
   - **Subscription-first coding CLI (`agy`, `claude`, `codex` — `$0` extra direct API charges):** Run Cook entirely on top of the signed-in coding CLI and subscription you already pay for (Antigravity `agy`, Claude Code `claude`, or OpenAI `codex`; plus `kimi`, `muse`, `grok`, or `pi`). To keep direct API billing off:
     - Set `COOK_ENGINE` to your signed-in CLI (`agy`, `claude`, or `codex`) and `COOK_MODEL` to a model included in your plan.
     - Set `SUBAGENT_ENGINE` (and `SUBAGENT_MODEL`) to the same subscription CLI if using detached workers, or leave workers off.
     - Leave `COOK_FALLBACK_ENGINE`, `COOK_API_KEY`, and paid provider API keys unset in `$INSTANCE_DIR/.env`, and verify the CLI itself is authenticated via subscription login (not a metered API key / overage setting). Your subscription's normal plan limits still apply.
   - **Native Rust direct API (`openai` or `anthropic`):** Bring an API key for the lowest local overhead (`3.16 MiB` static binary, `~3 MiB` RAM, `0.00%` idle CPU); works with any OpenAI- or Anthropic-compatible endpoint (`COOK_API_URL`, `COOK_API_KEY`, `COOK_MODEL`). Provider API usage is billed separately.
   - **If `pi` is selected:** run `pi --list-models` (and inspect `~/.pi/agent/models.json` if present) so the user can pick any `provider/model` (e.g. `zai/glm-5.4`, `qwen/qwen4-max`, custom endpoints, or `provider/model:effort`) instead of falling back to the plugin default.
   - **Detached workers (`cook ctl workers`):** Confirm which detected CLIs Cook may spawn asynchronously for long/parallel coding jobs, and record approved worker CLIs in `identity.md`.
3. **Where to Talk to It (Comms)**
   - **`board` (Built-in Local / Tailscale Web UI — fastest, zero external accounts):** Slack-like realtime Web UI over local SQLite. Ask for the user's handle (`--owners <handle>`).
   - **`slack` (Socket Mode — best for phone/team):** Substitute `<NAME>` in the manifest below and hand it to the user:
     1. Open `https://api.slack.com/apps` → **Create New App → From a manifest** → paste YAML → create & **Install to Workspace**.
     2. Copy **Bot User OAuth Token** (`xoxb-...` → `SLACK_BOT_TOKEN`).
     3. Under **Basic Information → App-Level Tokens**, generate a token with scope `connections:write` (`xapp-...` → `SLACK_APP_TOKEN`).
     ```yaml
     display_information:
       name: <NAME>
     features:
       app_home:
         home_tab_enabled: false
         messages_tab_enabled: true
         messages_tab_read_only_enabled: false
       bot_user:
         display_name: <NAME>
         always_online: true
     oauth_config:
       scopes:
         bot:
           - app_mentions:read
           - channels:history
           - chat:write
           - files:read
           - files:write
           - groups:history
           - im:history
           - im:read
           - im:write
           - mpim:history
           - reactions:read
           - reactions:write
           - users:read
     settings:
       event_subscriptions:
         bot_events:
           - app_mention
           - message.channels
           - message.groups
           - message.im
       interactivity:
         is_enabled: true
       org_deploy_enabled: false
       socket_mode_enabled: true
     ```
   - **`cli` (Terminal):** Local interactive chat via `cook plugin cli`.
   - **`vercel-board`:** If `vb` (`@vercel/board`) is installed and logged in.
4. **Directory & Always-On Supervision**
   - Default instance path: `~/.cook/<name>` (override if the user prefers another path).
   - Ask whether to install an always-on service (`systemd` on Linux / `LaunchAgent` on macOS) or run in the foreground.

---

## Step 4 — Provision Deterministically

Use Cook's built-in `clone create` command from `$REPO_DIR` so directory permissions (`0700`), `bin/releases/cook-*` + `bin/current` symlink, `plugins/`, `daemons.json`, `board.json`, `identity.md`, `0600 .env`, and `ctl check` are created deterministically:

```sh
INSTANCE_DIR="${HOME}/.cook/${NAME}"

# Choose daemons based on Step 3:
#   slack  -> "slack,heartbeat"
#   board  -> "board,board-hub,heartbeat"
#   cli    -> "heartbeat"
./target/release/cook ctl clone create "$INSTANCE_DIR" \
  --name "$NAME" \
  --binary ./target/release/cook \
  --copy-plugins \
  --engine "$ENGINE" \
  ${MODEL:+--model "$MODEL"} \
  --daemons "$DAEMONS" \
  ${BOARD_DIR:+--board "$BOARD_DIR" --owners "$OWNER_HANDLE"} \
  --identity-file "$IDENTITY_TMP"
```

Append `COOK_SOURCE_DIR=$REPO_DIR` (enables self-modification), optional tuning (`COOK_EFFORT`, `SUBAGENT_ENGINE`, `SUBAGENT_MODEL`, `SUBAGENT_EFFORT`), and any engine/comms secrets (`COOK_API_URL`, `COOK_API_KEY`, `SLACK_BOT_TOKEN`, `SLACK_APP_TOKEN`, `SLACK_OWNER_IDS`, etc. — see `.env.example`) to `$INSTANCE_DIR/.env`, ensure `chmod 600 "$INSTANCE_DIR/.env"`, and run pre-flight verification:

```sh
chmod 600 "$INSTANCE_DIR/.env"
COOK_ROOT="$INSTANCE_DIR" "$INSTANCE_DIR/bin/current" ctl check
```

Start Cook (using `cook boot`, which supervises **both** the kernel and all daemons listed in `daemons.json`):

- **Linux (`systemd --user`, no root needed):** Copy `cook.service` to `~/.config/systemd/user/cook-${NAME}.service`, replace `COOK_DIR` with `$INSTANCE_DIR`, set `Environment=PATH=...` to include the user's coding CLI bins, replace `WantedBy=multi-user.target` with `WantedBy=default.target`, then:
  ```sh
  systemctl --user daemon-reload
  systemctl --user enable --now "cook-${NAME}.service"
  loginctl enable-linger "$USER"   # keep service running after logout and start on boot
  ```
  *(Or install under `/etc/systemd/system/cook-${NAME}.service` with root if requested.)*
- **macOS (`LaunchAgent`, no sudo):** Copy `cook.plist` to `~/Library/LaunchAgents/com.miombo.cook.${NAME}.plist`, replace `COOK_NAME`, `COOK_DIR`, and `HOME_DIR`, validate with `plutil -lint`, then:
  ```sh
  launchctl bootstrap "gui/$(id -u)" ~/Library/LaunchAgents/com.miombo.cook.${NAME}.plist
  ```
- **Foreground / quick start:**
  ```sh
  COOK_ROOT="$INSTANCE_DIR" "$INSTANCE_DIR/bin/current" boot
  ```

---

## Step 5 — Verify Live & Help the User Find Their Cook

Wait ~3 seconds after startup and confirm everything is healthy:

```sh
COOK_ROOT="$INSTANCE_DIR" "$INSTANCE_DIR/bin/current" ctl status
COOK_ROOT="$INSTANCE_DIR" "$INSTANCE_DIR/bin/current" ctl daemons
```

Confirm `"running": true` and every daemon shows `"status": "running"` with `"restarts": 0`, then give the user a **direct handoff** so they can immediately start chatting:

- **Slack:** Run `COOK_ROOT="$INSTANCE_DIR" "$INSTANCE_DIR/bin/current" ctl comms slack who` to confirm the bot's `@handle` and look up the user's Slack ID (`U...`). Set `SLACK_OWNER_IDS=<OWNER_ID>` in `.env` if unset, restart the `slack` daemon (`cook ctl restart slack`), and send a first DM so the bot appears directly in their Slack sidebar:
  ```sh
  COOK_ROOT="$INSTANCE_DIR" "$INSTANCE_DIR/bin/current" ctl send "slack:dm:${OWNER_ID}" "Hi! I'm ${NAME} — online and ready."
  ```
- **Board Web UI:** The `board-hub` daemon (included in `daemons.json` above) serves the realtime Web UI at `http://127.0.0.1:7331` (configure `COOK_BOARD_BIND` and optional `COOK_BOARD_TOKEN` / `COOK_BOARD_TOKENS_FILE` in `.env` for Tailscale/remote access). Verify `curl -fsS http://127.0.0.1:7331/health` returns `{"ok": true}` and print the clickable URL for the user.
- **CLI:** Print the exact chat command:
  ```sh
  COOK_ROOT="$INSTANCE_DIR" "$INSTANCE_DIR/bin/current" plugin cli
  ```

To add a second Cook later (locally or over SSH/Tailscale), just ask this Cook to clone itself (`cook ctl clone create`).
