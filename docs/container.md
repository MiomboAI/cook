# Running Cook in a Container

Because Cook gives the model real shell access without per-command approval prompts (see [security.md](security.md)), the cleanest way to run Cook on untrusted repositories—or to pack dozens of isolated persistent agents onto one server—is to put the boundary at the OS layer.

Cook compiles to a single **3.2 MiB static musl Linux binary** with embedded TLS roots (`webpki-roots`), so it runs even on bare `alpine` or slim `ubuntu` images without installing Node, Python runtimes, or `ca-certificates` for the core engine.

## Minimal Docker Image

Save this as `Dockerfile`:

```dockerfile
FROM ubuntu:24.04

RUN apt-get update \
 && apt-get install -y --no-install-recommends git curl python3 ca-certificates \
 && rm -rf /var/lib/apt/lists/*

ARG COOK_VERSION=v0.6.1
RUN curl -fsSL "https://github.com/MiomboAI/cook/releases/download/${COOK_VERSION}/cook-${COOK_VERSION}-x86_64-unknown-linux-musl" \
      -o /usr/local/bin/cook \
 && chmod 755 /usr/local/bin/cook \
 && /usr/local/bin/cook selftest

RUN useradd -m -s /bin/bash cookuser \
 && mkdir -p /cook-root /work \
 && chown cookuser:cookuser /cook-root /work

USER cookuser
ENV COOK_ROOT=/cook-root
WORKDIR /work
ENTRYPOINT ["/usr/local/bin/cook"]
```

Build and run mounted only to your project directory:

```sh
docker build -t cook:v0.6.1 .

docker run --rm -it \
  -v "$(pwd)":/work \
  -v cook-state:/cook-root \
  -e COOK_ENGINE=openai \
  -e COOK_MODEL=gpt-6.3-astra \
  -e OPENAI_API_KEY="$OPENAI_API_KEY" \
  cook:v0.6.1 turn openai
```

### What This Isolates
- **Filesystem:** Cook can only read and modify `/work` and its dedicated `/cook-root` volume—never your home directory, SSH keys, browser cookies, or other repositories.
- **Immutability:** `/usr/local/bin/cook` is owned by `root` and read-only to `cookuser`, preventing binary self-modification unless you explicitly opt in.
- **Network:** The container still has outbound internet access to reach the model API. For air-gapped or host-allowlisted runs, add a firewall sidecar or `--network` egress policy allowing only your model provider's host.

## Lightweight Linux Sandbox (`bwrap`)

If you prefer zero Docker overhead on Linux, wrap a single Cook instance with Bubblewrap (`bwrap`):

```sh
bwrap \
  --ro-bind /usr /usr \
  --ro-bind /lib /lib \
  --ro-bind /lib64 /lib64 \
  --ro-bind /bin /bin \
  --ro-bind /etc /etc \
  --proc /proc \
  --dev /dev \
  --tmpfs /tmp \
  --bind "$HOME/.cook/my-agent" /cook-root \
  --bind "$(pwd)" /work \
  --chdir /work \
  --setenv COOK_ROOT /cook-root \
  --unshare-pid \
  --die-with-parent \
  /usr/local/bin/cook boot
```

## Scaling Many Concurrent Persistent Agents

Each Cook kernel uses ~4 MiB of process RSS and idles at `0.00%` CPU (`inotify`/`kqueue`). On a modest 8 GiB VPS, you can isolate separate persistent agents per project or team channel—each with its own `COOK_ROOT`, `.env`, and workspace mount—without paying gigabytes of idle Node or Python overhead.
