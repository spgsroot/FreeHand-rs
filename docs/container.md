# Running Freehand in a container

Freehand has no sandbox: the model's commands run with your permissions (see the
[security model](security.md)). When you work on a repository you do not trust, or want a task to
run unattended, put the boundary around Freehand itself. A container that sees only your project and a home of its
own is the simplest way.

What this gives you: commands can change the project folder you mount and nothing else on your machine. They cannot
read your home directory, SSH keys, cloud credentials or other repositories. What it does not: the container still
reaches the network (it has to, to reach the model), so anything in the mounted folder can be sent out, and whatever
the model writes into the folder is there when you open it on your machine (review it, including `.git/hooks` and
`.git/config`, before running it outside).

## The image

Save this as `Dockerfile` in an empty folder:

```dockerfile
FROM rust:1.98-bookworm AS build

RUN apt-get update \
 && apt-get install -y --no-install-recommends git ca-certificates \
 && rm -rf /var/lib/apt/lists/*

# Built from the source on GitHub; --build-arg FREEHAND_REF=v0.1.2 pins a release.
ARG FREEHAND_REF=main
RUN git clone --depth 1 --branch "$FREEHAND_REF" https://github.com/microsoft/FreeHand /src
WORKDIR /src
RUN cargo build --release --locked --bin freehand

FROM debian:bookworm-slim

# The native binary is dynamically linked against glibc and OpenSSL.
RUN apt-get update \
 && apt-get install -y --no-install-recommends git ca-certificates libssl3 \
 && rm -rf /var/lib/apt/lists/*

COPY --from=build /src/target/release/freehand /usr/local/bin/freehand

# Freehand's own home (sign-in, sessions, settings) lives in a volume, not in your home directory.
ENV FREEHAND_HOME=/freehand-home
RUN mkdir -p /freehand-home /work && chmod 777 /freehand-home /work
WORKDIR /work
ENTRYPOINT ["freehand"]
```

Add what your projects need to build and test (`nodejs`, `build-essential`, ...) to the runtime `apt-get install`
line, so the model does not have to install it on every run.

The Linux release matrix is glibc on x86_64 and aarch64; Alpine/musl images are not a target. The public installer
is `install.sh` and needs a POSIX shell, `mktemp`, `awk`, `tar`, `curl` or `wget`, and `sha256sum` or `shasum`. The image above builds
from source so it works before a matching release archive exists; if the release carries
`freehand-<version>-<target>.tar.gz` and `SHA256SUMS-cli.txt`, the runtime stage can install the binary with
`install.sh` instead. No model runtime is copied into the image.

```bash
docker build -t freehand .
```

## Signing in

**With an API key** (the simplest): pass it from your environment.

```bash
docker run --rm -it -v "$PWD":/work -v freehand-home:/freehand-home -e OPENAI_API_KEY freehand
```

Use `-e ANTHROPIC_API_KEY` and `--provider anthropic` for Claude, or the variable your gateway uses.

**With ChatGPT:** the sign-in returns to a port on 127.0.0.1, which the browser on your machine cannot reach inside a
container. Sign in on your machine into a Freehand home kept only for the container, and mount that:

```bash
FREEHAND_HOME=~/.freehand-container freehand login
docker run --rm -it -v "$PWD":/work -v ~/.freehand-container:/freehand-home freehand
```

Keep that folder for the container only: do not point an ordinary `freehand` session on your machine at it, since
the container can write to its settings (hooks among them).

## Using it

Everything after the image name goes to `freehand`:

```bash
docker run --rm -it -v "$PWD":/work -v freehand-home:/freehand-home -e OPENAI_API_KEY freehand          # a session
docker run --rm -it -v "$PWD":/work -v freehand-home:/freehand-home -e OPENAI_API_KEY freehand -c       # continue it
docker run --rm -v "$PWD":/work -v freehand-home:/freehand-home -e OPENAI_API_KEY freehand -p "fix the failing test"
```

The sessions, the folder's trust answer and `/undo` snapshots stay in the `freehand-home` volume between runs. An
existing `freehand-home` volume keeps the same profile layout, so it can be mounted as it is; back it up before
switching images.

- **File ownership (Linux).** The container runs as root, so files it creates in the project belong to root. Add
  `--user "$(id -u):$(id -g)" -e HOME=/tmp` to run as you, and use it on every run with that volume: a volume first
  used as root keeps its sessions root's, and a later run as you cannot write there (`docker volume rm
  freehand-home` starts it again).
- **The project looks empty inside (macOS).** Colima and some other runtimes share only your home directory with
  their VM by default, so a project elsewhere (under `/tmp`, another disk) is mounted as an empty folder. Keep the
  project under your home directory, or add the path to the runtime's mounts.
- **Committing and pushing.** The container has no SSH keys or git credentials, so the model can commit but not
  push. Push from your machine after reading what it did.
- **Do not mount** your home directory, `~/.ssh`, `/var/run/docker.sock` or an SSH agent socket into the container:
  each of them hands back what the container takes away.
- **`freehand web`** in a container listens on the container's own 127.0.0.1, which your browser cannot reach; use
  the terminal interface there.
