#!/bin/bash
# Run a game (native .sh/binary, Windows .exe via Wine, or a Steam launch via
# Proton) inside a bubblewrap sandbox.
#
# Inside the sandbox the game:
#   - has no network (only loopback)
#   - sees an empty $HOME, except its own save dir / Wine prefix
#   - sees / read-only; only its own game directory is writable
#   - cannot see /mnt, /media (NAS, other drives)
#   - cannot reach D-Bus, ssh-agent, gpg-agent, kwallet or systemd --user
#     (all of /run/user/$UID is hidden except Wayland, PipeWire and Pulse sockets)
#   - gets a private /dev/shm
#
# Usage: sandbox-game.sh /path/to/Game.sh|Game.exe [args...]
#   As a Steam launch option:  /path/to/sandbox-game.sh %command%
#
# GamMa embeds this file and installs it as
# ~/.local/share/gamma/sandbox-game.sh, which is the path its menu entries and
# Steam shortcuts use. Edit it here, in the repo, not the installed copy: GamMa
# overwrites the installed copy when they differ.
#
# Steam launch with Proton selected (Properties -> Compatibility): the Proton
# version and prefix are whatever Steam chose - compatdata/<appid> in the Steam
# library, passed in as STEAM_COMPAT_DATA_PATH. Steam's own steam-launch-wrapper
# and reaper stay outside the sandbox so Steam can still track and stop the game;
# the Steam Linux Runtime, Proton and the game run inside. Visible read-only:
# Proton, the runtime and Steam's client libraries. Writable: the game dir,
# compatdata/<appid> and shadercache/<appid>. The rest of the Steam dir (login
# token, config/, userdata/, web cookies) is hidden.
#
# SANDBOX_DEBUG=1 writes a launch log (and Proton's log) to
# ~/.local/share/game_saves/<game>/.

ALL_ARGS=("$@")

# 1. Steam + Proton? %command% looks like
#    steam-launch-wrapper -- reaper SteamLaunch AppId=N -- <runtime>/_v2-entry-point
#        --verb=waitforexitandrun -- <tool>/proton waitforexitandrun <game.exe>
PROTON_IDX=-1
for i in "${!ALL_ARGS[@]}"; do
    a=${ALL_ARGS[$i]}
    if [[ $a == */proton ]] && [ -f "$a" ]; then PROTON_IDX=$i; break; fi
done

OUTER=()   # Steam's launcher chain, run unsandboxed
INNER=()   # runtime + Proton + game, run sandboxed
TARGET_EXEC=""
GAME_ARGS=()
APPID=""

if [ "$PROTON_IDX" -ge 0 ]; then
    SPLIT=-1
    for i in "${!ALL_ARGS[@]}"; do
        [ "$i" -ge "$PROTON_IDX" ] && break
        a=${ALL_ARGS[$i]}
        [[ $a == AppId=* ]] && APPID=${a#AppId=}
        if [ "$a" = "--" ] && [ -n "$APPID" ]; then SPLIT=$i; break; fi
    done
    if [ "$SPLIT" -ge 0 ]; then
        OUTER=("${ALL_ARGS[@]:0:$((SPLIT + 1))}")
        INNER=("${ALL_ARGS[@]:$((SPLIT + 1))}")
    else
        INNER=("${ALL_ARGS[@]}")
    fi
    # proton <verb> <game.exe> [args...]
    TARGET_EXEC=${ALL_ARGS[$((PROTON_IDX + 2))]}
    [ -z "$APPID" ] && APPID=${SteamAppId:-$STEAM_COMPAT_APP_ID}
else
    # 2. Not Proton: clean variables injected by Steam
    unset LD_PRELOAD LD_LIBRARY_PATH PYTHONHOME PYTHONPATH
    unset STEAM_COMPAT_CLIENT_INSTALL_PATH STEAM_COMPAT_DATA_PATH

    # Target = first arg that is a file outside Steam's own directories;
    # the rest are game args
    for arg in "$@"; do
        if [ -z "$TARGET_EXEC" ] && [ -f "$arg" ]; then
            case "$(readlink -f "$arg")" in
                */ubuntu12_32/*|*/ubuntu12_64/*|*/steamrt32/*|*/steamrt64/*|*/steamapps/common/SteamLinuxRuntime*) continue ;;
            esac
            TARGET_EXEC="$arg"
        elif [ -n "$TARGET_EXEC" ]; then
            GAME_ARGS+=("$arg")
        fi
    done
    [ -z "$TARGET_EXEC" ] && TARGET_EXEC="$1"
fi

# 3. Resolve absolute paths safely
FULL_EXEC_PATH=$(readlink -f "$TARGET_EXEC")
GAME_DIR=$(dirname "$FULL_EXEC_PATH")
EXEC_NAME=$(basename "$FULL_EXEC_PATH")
# Game root = top-level folder under a game library if the exe is inside one,
# else the exe's folder; game name = the root's last component. The libraries
# are the `library = <dir>` lines of GamMa's settings file (default
# /opt/games); with nested libraries the deepest wins. Must match
# naming::game_root in GamMa (wiki/Sandbox-Contract.md).
GAMMA_SETTINGS="${XDG_CONFIG_HOME:-$HOME/.config}/gamma/settings.conf"
[[ "$GAMMA_SETTINGS" == /* ]] || GAMMA_SETTINGS="$HOME/.config/gamma/settings.conf"
LIBRARIES=()
if [ -f "$GAMMA_SETTINGS" ]; then
    while IFS= read -r line || [ -n "$line" ]; do
        if [[ $line =~ ^[[:space:]]*library[[:space:]]*=[[:space:]]*(/.*[^[:space:]])[[:space:]]*$ ]]; then
            lib=$(readlink -f "${BASH_REMATCH[1]}") && [ -n "$lib" ] && [ "$lib" != / ] && LIBRARIES+=("$lib")
        fi
    done < "$GAMMA_SETTINGS"
else
    LIBRARIES=(/opt/games)
fi
GAME_ROOT="$GAME_DIR"
GAME_NAME=$(basename "$GAME_DIR")
LIBRARY=""
for lib in "${LIBRARIES[@]}"; do
    [[ "$GAME_DIR" == "$lib"/* ]] && [ ${#lib} -gt ${#LIBRARY} ] && LIBRARY=$lib
done
if [ -n "$LIBRARY" ]; then
    GAME_NAME=${GAME_DIR#"$LIBRARY"/}
    GAME_NAME=${GAME_NAME%%/*}
    GAME_ROOT="$LIBRARY/$GAME_NAME"
fi

if [ ! -f "$FULL_EXEC_PATH" ] || [ ! -d "$GAME_DIR" ] || [ "$GAME_DIR" = "$HOME" ] || [ "$GAME_DIR" = "/" ]; then
    echo "Error: Invalid game target: $TARGET_EXEC" >&2
    exit 1
fi

# 4. Host-side persistent dirs
SAVE_DIR="$HOME/.local/share/game_saves/$GAME_NAME"
mkdir -p "$SAVE_DIR"

# Every launch: args, Steam's compat variables and all error output go to
# last-launch.log (overwritten each time). A plain file, not a pipe: a tee
# process would keep Steam's reaper waiting forever after the game exits.
LOG="$SAVE_DIR/last-launch.log"
{
    echo "=== $(date '+%F %T')"
    printf 'arg: %q\n' "${ALL_ARGS[@]}"
    env | grep -E '^(STEAM_COMPAT|SteamAppId|SteamGameId|LD_PRELOAD|DISPLAY|WAYLAND|XAUTHORITY)' | sort
    echo "---"
} >"$LOG"
exec 2>>"$LOG"
[ "$SANDBOX_DEBUG" = 1 ] && set -x

R="/run/user/$(id -u)"
ARGS=(
  --unshare-all                 # no network, own pid/ipc/uts namespaces
  --die-with-parent
  --new-session                 # blocks terminal input injection (TIOCSTI)
  --ro-bind / /
  --dev-bind /dev /dev          # GPU, sound, controllers
  --tmpfs /dev/shm
  --proc /proc
  --tmpfs /tmp
  --tmpfs /mnt --tmpfs /media
  --tmpfs "$HOME"
  --tmpfs "$R"
  --bind "$GAME_ROOT" "$GAME_ROOT"
  --bind "$SAVE_DIR" "$HOME/.renpy"
  --bind "$SAVE_DIR" "$HOME/.local/share/$GAME_NAME"
  --bind "$SAVE_DIR" "$HOME/.config/$GAME_NAME"
  --setenv XDG_RUNTIME_DIR "$R"
  --unsetenv SSH_AUTH_SOCK --unsetenv DBUS_SESSION_BUS_ADDRESS
  --unsetenv GPG_AGENT_INFO --unsetenv SESSION_MANAGER
  --chdir "$GAME_DIR"
)

# Display and audio sockets only
[ -n "$WAYLAND_DISPLAY" ] && [ -S "$R/$WAYLAND_DISPLAY" ] && ARGS+=(--ro-bind "$R/$WAYLAND_DISPLAY" "$R/$WAYLAND_DISPLAY")
[ -S "$R/pipewire-0" ] && ARGS+=(--ro-bind "$R/pipewire-0" "$R/pipewire-0")
[ -d "$R/pulse" ]      && ARGS+=(--ro-bind "$R/pulse" "$R/pulse")
[ -d /tmp/.X11-unix ]  && ARGS+=(--ro-bind /tmp/.X11-unix /tmp/.X11-unix)
[ -n "$XAUTHORITY" ] && [ -f "$XAUTHORITY" ] && ARGS+=(--ro-bind "$XAUTHORITY" "$XAUTHORITY")

# Bind a path if it exists (ro or rw); refuses $HOME, / and top-level mounts
bind_path() {
    local mode=$1 p
    p=$(readlink -f "$2" 2>/dev/null) || return 0
    [ -e "$p" ] || return 0
    case "$p" in /|"$HOME"|/mnt|/media) return 0 ;; esac
    case "$(dirname "$p")" in /mnt|/media|/media/"$USER") return 0 ;; esac   # whole drive
    if [ "$mode" = rw ]; then ARGS+=(--bind "$p" "$p"); else ARGS+=(--ro-bind "$p" "$p"); fi
}

# 5. Launch
if [ "$PROTON_IDX" -ge 0 ]; then
    STEAM_ROOT=$(readlink -f "${STEAM_COMPAT_CLIENT_INSTALL_PATH:-$HOME/.steam/root}")
    [ -z "$APPID" ] && { echo "Error: no Steam AppId found" >&2; exit 1; }
    COMPAT_DATA=${STEAM_COMPAT_DATA_PATH:-$STEAM_ROOT/steamapps/compatdata/$APPID}
    SHADER_DIR=${STEAM_COMPAT_SHADER_PATH:-$STEAM_ROOT/steamapps/shadercache/$APPID}
    mkdir -p "$COMPAT_DATA" "$SHADER_DIR"

    # Steam client pieces Proton and the runtime load (no config/userdata/tokens)
    for d in ubuntu12_32 ubuntu12_64 steamrt32 steamrt64 linux32 linux64 legacycompat \
             steamclient.dll steamclient64.dll; do
        bind_path ro "$STEAM_ROOT/$d"
    done
    ARGS+=(
      --symlink "$STEAM_ROOT" "$HOME/.steam/root"
      --symlink "$STEAM_ROOT" "$HOME/.steam/steam"
      --symlink "$STEAM_ROOT/steamrt32" "$HOME/.steam/bin32"
      --symlink "$STEAM_ROOT/steamrt64" "$HOME/.steam/bin64"
      --symlink "$STEAM_ROOT/linux32" "$HOME/.steam/sdk32"
      --symlink "$STEAM_ROOT/linux64" "$HOME/.steam/sdk64"
      --symlink "$STEAM_ROOT" "$HOME/.local/share/Steam"
    )

    # Proton and the runtime(s): read-only. The runtime builds a working copy in
    # its var/ dir out of hardlinks to its own files, so a writable var/ would let
    # the game modify the runtime every other Steam game uses. Instead var/ is a
    # private tmpfs (copy in RAM, gone after exit). Only the empty .ref lock files
    # of the shared runtime are writable.
    # Later binds override earlier ones, so all read-only tool dirs come first.
    # STEAM_COMPAT_MOUNTS / STEAM_COMPAT_LIBRARY_PATHS (whole Steam libraries)
    # are deliberately not exposed.
    TOOL_DIRS=()
    IFS=: read -ra EXTRA <<< "$STEAM_COMPAT_TOOL_PATHS"
    for d in "$(dirname "${ALL_ARGS[$PROTON_IDX]}")" "$(dirname "${INNER[0]}")" "${EXTRA[@]}"; do
        d=$(readlink -f "$d" 2>/dev/null) && [ -d "$d" ] || continue
        [[ " ${TOOL_DIRS[*]} " == *" $d "* ]] || TOOL_DIRS+=("$d")
    done
    for d in "${TOOL_DIRS[@]}"; do bind_path ro "$d"; done
    for d in "${TOOL_DIRS[@]}"; do
        for ref in "$d"/*/files/.ref; do [ -f "$ref" ] && bind_path rw "$ref"; done
        [ -d "$d/var" ] && ARGS+=(--tmpfs "$d/var")
    done

    # Writable: prefix, shader cache, and the game's install dir for Steam store games
    bind_path rw "$COMPAT_DATA"
    bind_path rw "$SHADER_DIR"
    mkdir -p "$STEAM_ROOT/steamapps/shadercache/$APPID" && bind_path rw "$STEAM_ROOT/steamapps/shadercache/$APPID"
    [ -n "$STEAM_COMPAT_INSTALL_PATH" ] && bind_path rw "$STEAM_COMPAT_INSTALL_PATH"

    ARGS+=(
      --setenv STEAM_COMPAT_DATA_PATH "$COMPAT_DATA"
      --setenv STEAM_COMPAT_CLIENT_INSTALL_PATH "$STEAM_ROOT"
      --setenv WINEDLLOVERRIDES "winemenubuilder.exe=d${WINEDLLOVERRIDES:+;$WINEDLLOVERRIDES}"
      --unsetenv LD_PRELOAD     # Steam overlay; it can't reach Steam from in here anyway
      --unsetenv STEAM_COMPAT_MOUNTS --unsetenv STEAM_COMPAT_LIBRARY_PATHS
    )
    if [ "$SANDBOX_DEBUG" = 1 ]; then
        ARGS+=(--bind "$SAVE_DIR" "$SAVE_DIR" --setenv PROTON_LOG 1 --setenv PROTON_LOG_DIR "$SAVE_DIR")
    fi
    exec "${OUTER[@]}" bwrap "${ARGS[@]}" "${INNER[@]}"
fi

case "${EXEC_NAME,,}" in
  *.exe)
    PREFIX="$HOME/.local/share/game_prefixes/$GAME_NAME"
    mkdir -p "$PREFIX"
    ARGS+=(
      --bind "$PREFIX" "$PREFIX"
      --setenv WINEPREFIX "$PREFIX"
      # no Wine menu/desktop-file integration, no Mono/Gecko install prompts
      --setenv WINEDLLOVERRIDES "winemenubuilder.exe=d;mscoree=;mshtml="
      --setenv WINEDEBUG "-all"
    )
    exec bwrap "${ARGS[@]}" wine "$FULL_EXEC_PATH" "${GAME_ARGS[@]}"
    ;;
  *)
    exec bwrap "${ARGS[@]}" "$FULL_EXEC_PATH" "${GAME_ARGS[@]}"
    ;;
esac
