#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Drive the ordinary Karin executable through its explicit local composition.

Uses native AT-SPI discovery and accessible Click events, plus actual XTest
keyboard, typing and backdrop-pointer events. No controller or Gtk test API.
The executable owns all synthetic HTTP/audio. No live credentials or account.
Use Xvfb and at-spi2-registryd. Offline cache mode starts a private session bus;
the other modes expect an existing private session bus.
"""

import argparse
import hashlib
import json
import os
import re
import secrets
from pathlib import Path
import subprocess
import sys
import tempfile
import time
from collections import deque
from gi.repository import Gio, GLib

ACCESS = "org.a11y.atspi.Accessible"
COMPONENT = "org.a11y.atspi.Component"
NAVIGATION_TABS = ("Главная", "Что послушать", "Моя коллекция", "Плейлисты")
parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("binary", type=Path)
parser.add_argument("--out", required=True, type=Path)
parser.add_argument("--theme", choices=["light", "dark"], default="light")
parser.add_argument("--expected-revision")
parser.add_argument(
    "--binary-artifact",
    type=Path,
    help="Actual ELF when binary is an installed-package launcher",
)
parser.add_argument("--separate-accessibility-bus", action="store_true")
parser.add_argument("--registry", default="/usr/libexec/at-spi2-registryd")
parser.add_argument(
    "--welcome-only", action="store_true", help="Drive signed-out startup and cancel login"
)
parser.add_argument(
    "--offline-cache-acceptance",
    action="store_true",
    help="Seed the original MP3 online, then reopen in a separate network namespace",
)
parser.add_argument(
    "--flatpak-ref",
    help="Use an installed test Flatpak for offline acceptance, with the exact ELF as binary",
)
args = parser.parse_args()
if args.offline_cache_acceptance and args.welcome_only:
    parser.error("Select one fixture mode")
if args.offline_cache_acceptance and args.separate_accessibility_bus:
    parser.error("Offline cache acceptance starts its own accessibility registry")
if args.flatpak_ref and (not args.offline_cache_acceptance or not os.environ.get("FLATPAK_USER_DIR")):
    parser.error("Flatpak acceptance requires --offline-cache-acceptance and an isolated FLATPAK_USER_DIR")
if args.flatpak_ref and args.binary_artifact:
    parser.error("Flatpak acceptance reports the ELF verified against the installed deployment")
if args.offline_cache_acceptance and not os.environ.get("KARIN_OFFLINE_ACCEPTANCE_PRIVATE_BUS"):
    # Keep portals and wallets from auto-activating against the live session.
    # The driver starts its own accessibility registry on this test-only bus.
    with tempfile.TemporaryDirectory(prefix="karin-offline-acceptance-bus-") as temporary:
        bus_config = Path(temporary) / "session.conf"
        bus_config.write_text('''<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN" "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
<busconfig>
  <type>session</type><listen>unix:tmpdir=/tmp</listen><auth>EXTERNAL</auth>
  <policy context="default"><allow send_destination="*"/><allow receive_sender="*"/><allow own="*"/></policy>
</busconfig>
''')
        result = subprocess.run(
            ["dbus-run-session", "--config-file", str(bus_config), "--",
             sys.executable, str(Path(__file__).resolve()), *sys.argv[1:]],
            env={**os.environ, "KARIN_OFFLINE_ACCEPTANCE_PRIVATE_BUS": "1"},
            timeout=100,
        )
        raise SystemExit(result.returncode)
driver_sha256 = hashlib.sha256(Path(__file__).read_bytes()).hexdigest()
out = args.out.resolve()
out.mkdir(mode=0o700, parents=True, exist_ok=False)
env = os.environ.copy()
for kind in ["config", "cache", "data", "state", "runtime"]:
    directory = out / kind
    directory.mkdir(mode=0o700)
    key = "XDG_RUNTIME_DIR" if kind == "runtime" else f"XDG_{kind.upper()}_HOME"
    env[key] = str(directory)
env.update(
    GTK_A11Y="atspi",
    AT_SPI_BUS_ADDRESS=os.environ["DBUS_SESSION_BUS_ADDRESS"],
    KARIN_LYRICS_DIAGNOSTICS="1",
    G_DEBUG="fatal-warnings",
)
if args.offline_cache_acceptance:
    # A Flatpak must observe its own routing table, not a desktop portal's
    # report about the host connection.
    env.update(
        GIO_USE_NETWORK_MONITOR="netlink",
        KARIN_AUDIO_CACHE_DIAGNOSTICS="1",
        G_DEBUG="fatal-criticals",
    )
# Exercise the retired style value through the ordinary settings loader.
# This is a migration fixture, never an available presentation.
profile_marker = out / "config" / ".karin-original-fixture"
profile_marker.write_text("original-local-fixture-v1\n")
profile_marker.chmod(0o600)
settings = out / "config" / "io.github.tracerxbrhd.Karin" / "preferences.json"
settings.parent.mkdir(mode=0o700)
settings.write_text(
    json.dumps(
        {
            "version": 3,
            "preferences": {
                "ui_style": "liquid-glass",
                "appearance": args.theme,
                "remember_login": args.offline_cache_acceptance,
                "lyrics_external_auto": False,
            },
        }
    )
)
settings.chmod(0o600)
application_log = out / "application.log"
binary = args.binary.resolve()
if args.flatpak_ref:
    deployed = Path(subprocess.check_output(
        ["flatpak", "info", "--user", "--show-location", args.flatpak_ref], text=True,
    ).strip()).resolve(strict=True)
    installation = Path(os.environ["FLATPAK_USER_DIR"]).resolve(strict=True)
    assert deployed.is_relative_to(installation), "Flatpak is outside the isolated installation"
    installed_elf = deployed / "files" / "bin" / "karin"
    with installed_elf.open("rb") as deployed_file, binary.open("rb") as supplied_file:
        assert hashlib.file_digest(deployed_file, "sha256").digest() == hashlib.file_digest(
            supplied_file, "sha256"
        ).digest(), "the supplied ELF must match the installed Flatpak"
parent_network = os.readlink("/proc/self/ns/net") if args.offline_cache_acceptance else None
network_isolation = ["unshare", "--user", "--map-current-user", "--net", "--"]
network_check = r'''
parent_network=$1
fixture_profile=$2
startup_nonce=$3
shift 3
if test -n "$parent_network"; then
    network=$(readlink /proc/self/ns/net)
    interfaces=$(awk -F: 'NR > 2 { gsub(/[[:space:]]/, "", $1); print $1 }' /proc/net/dev)
    test "$network" != "$parent_network"
    test "$interfaces" = lo
    test "$(awk 'NR > 1 { count++ } END { print count+0 }' /proc/net/route)" -eq 0
    test -z "$(cat /proc/net/if_inet6)"
    result=$(LC_ALL=C bash -c ': > /dev/tcp/127.0.0.1/9' 2>&1 || true)
    case "$result" in
        *'Network is unreachable'*) ;;
        *) printf 'Offline loopback unexpectedly has a route\n' >&2; exit 1 ;;
    esac
    printf 'Karin offline acceptance: namespace=%s interfaces=lo ipv4_routes=0 ipv6_addresses=0 loopback=unreachable nonce=%s\n' "$network" "$startup_nonce"
fi
if test -n "$startup_nonce"; then
    # exec preserves this PID, including the sandbox's X11 PID namespace.
    printf 'Karin fixture process: pid=%s nonce=%s\n' "$$" "$startup_nonce"
    export KARIN_ACCEPTANCE_RUN_ID="$startup_nonce"
fi
if test -n "$fixture_profile"; then
    # Flatpak sets its own XDG defaults after processing --env flags.
    # Assign the test-only paths after entering the sandbox.
    export XDG_CONFIG_HOME="$fixture_profile/config"
    export XDG_DATA_HOME="$fixture_profile/data"
    export XDG_CACHE_HOME="$fixture_profile/cache"
    export XDG_STATE_HOME="$fixture_profile/state"
    export AT_SPI_BUS_ADDRESS="$DBUS_SESSION_BUS_ADDRESS"
fi
exec "$@"
'''


def launch_command(arguments, *, offline=False, startup_nonce=""):
    if args.flatpak_ref:
        fixture_keys = ["GTK_A11Y", "GIO_USE_NETWORK_MONITOR", "KARIN_AUDIO_CACHE_DIAGNOSTICS"]
        command = [
            "flatpak", "run", "--user", "--no-documents-portal", "--no-a11y-bus",
            "--socket=session-bus", f"--filesystem={out}",
        ]
        command.extend(f"--env={key}={env[key]}" for key in fixture_keys)
        if offline:
            # Flatpak's own namespace enables loopback. Keep the enclosing
            # namespace, whose only interface is down, through package startup.
            command = network_isolation + command + ["--share=network"]
        return command + [
            "--command=sh", args.flatpak_ref, "-eu", "-c", network_check, "sh",
            parent_network if offline else "", str(out), startup_nonce, "/app/bin/karin", *arguments,
        ]
    if offline:
        return network_isolation + [
            "sh", "-eu", "-c", network_check, "sh", parent_network, "", startup_nonce, str(binary), *arguments,
        ]
    if startup_nonce:
        return ["sh", "-eu", "-c", network_check, "sh", "", "", startup_nonce, str(binary), *arguments]
    return [str(binary), *arguments]


version = subprocess.check_output(launch_command(["--version"]), env=env, text=True)
assert (
    "Source commit: " in version and "Profile: " in version and "Package: " in version
)
if args.expected_revision:
    assert f"Source commit: {args.expected_revision}" in version
    assert "Source state: clean" in version
(out / "version.txt").write_text(version)
session_bus = Gio.bus_get_sync(Gio.BusType.SESSION)
if args.separate_accessibility_bus:
    address = session_bus.call_sync(
        "org.a11y.Bus",
        "/org/a11y/bus",
        "org.a11y.Bus",
        "GetAddress",
        None,
        None,
        Gio.DBusCallFlags.NONE,
        5000,
        None,
    ).unpack()[0]
    env["AT_SPI_BUS_ADDRESS"] = address
    bus = Gio.DBusConnection.new_for_address_sync(
        address,
        Gio.DBusConnectionFlags.AUTHENTICATION_CLIENT
        | Gio.DBusConnectionFlags.MESSAGE_BUS_CONNECTION,
        None,
        None,
    )
    registry = None
else:
    bus = session_bus
    registry = subprocess.Popen(
        [args.registry],
        env=env,
        stdout=(out / "registry.log").open("w"),
        stderr=subprocess.STDOUT,
    )
app = None


def call(ref, interface, method, params=None):
    return bus.call_sync(
        ref[0],
        ref[1],
        interface,
        method,
        params,
        None,
        Gio.DBusCallFlags.NONE,
        1000,
        None,
    ).unpack()


def prop(ref, interface, name):
    return call(
        ref,
        "org.freedesktop.DBus.Properties",
        "Get",
        GLib.Variant("(ss)", (interface, name)),
    )[0]


def tree(root=None, *, depth_first=False):
    queue = deque(
        [root or ("org.a11y.atspi.Registry", "/org/a11y/atspi/accessible/root")]
    )
    result = []
    visited = set()

    def add_children(ref):
        children = call(ref, ACCESS, "GetChildren")[0]
        if depth_first:
            queue.extendleft(reversed(children))
        else:
            queue.extend(children)

    while queue and len(visited) < 700:
        ref = tuple(queue.popleft())
        if not ref[0] or ref in visited:
            continue
        visited.add(ref)
        try:
            name = prop(ref, ACCESS, "Name")
            role = call(ref, ACCESS, "GetRoleName")[0]
            bounds = call(ref, COMPONENT, "GetExtents", GLib.Variant("(u)", (0,)))[0]
            states = call(ref, ACCESS, "GetState")[0]
            result.append(
                dict(ref=ref, name=name, role=role, bounds=bounds, states=states)
            )
            add_children(ref)
        except GLib.Error:
            try:
                add_children(ref)
            except GLib.Error:
                pass
    return result


def visible(item):
    x, y, w, h = item["bounds"]
    return (
        x > -10000
        and y > -10000
        and w > 0
        and h > 0
        and bool(item["states"][0] & (1 << 25))
    )


def wait(predicate, label, seconds=14):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        if app is not None and app.poll() is not None:
            raise AssertionError(
                f"Application exited during {label}; inspect application.log"
            )
        value = predicate()
        if value:
            return value
        time.sleep(0.04)
    (out / "failed-tree.json").write_text(
        json.dumps(tree(), ensure_ascii=False, indent=2)
    )
    raise AssertionError(f"Native user operation timed out: {label}")


def find(name, role=None):
    return next(
        (
            x
            for x in tree()
            if x["name"] == name and (role is None or x["role"] == role) and visible(x)
        ),
        None,
    )


def widget(name, role=None):
    return wait(lambda: find(name, role), name)


def track_row(title, location):
    return wait(
        lambda: next(
            (
                item
                for item in tree()
                if visible(item)
                and title in item["name"]
                and item["role"] in ("list item", "list box row", "button")
            ),
            None,
        ),
        f"track {title} in {location}",
    )


def open_liked_collection():
    click(widget("Моя коллекция", "toggle button"))
    click(widget("Мне нравится", "button"))

    def full_liked_visible():
        controls = {(item["name"], item["role"]) for item in tree() if visible(item)}
        return ("Мне нравится", "label") in controls and (
            "Мне нравится", "button"
        ) not in controls

    wait(full_liked_visible, "full liked page replaced the collection overview")


def input_(*values):
    subprocess.run(
        ["xdotool", *map(str, values)], check=True, timeout=5, stdout=subprocess.DEVNULL
    )


def click(item):
    # GTK 4.14/4.18 omit screen coordinates and GrabFocus. Use the same
    # accessible Click an assistive user sends to the native actionable child.
    actions = call(item["ref"], "org.a11y.atspi.Action", "GetActions")[0]
    if item["role"] == "button":
        # GtkMenuButton can expose its *menu entries* as outer actions. Index0
        # may enqueue a track rather than open the menu. Activate only this
        # button's own native toggle, never a global same-name match.
        toggles = [
            child
            for child in tree(item["ref"])
            if visible(child)
            and child["role"] == "toggle button"
            and child["name"] == item["name"]
        ]
        assert len(toggles) <= 1, "Ambiguous native MenuButton toggle"
        if toggles:
            item = toggles[0]
        else:
            assert actions, "Button has no native action or owned toggle"
    if item["role"] == "label":
        parent = prop(item["ref"], ACCESS, "Parent")
        item = next(
            current for current in tree() if tuple(current["ref"]) == tuple(parent)
        )
    if item["role"] == "menu item":
        items = [x for x in tree() if visible(x) and x["role"] == "menu item"]
        index = next(
            i for i, current in enumerate(items) if current["ref"] == item["ref"]
        )
        key("Home")
        for _ in range(index):
            key("Down")
        key("Return")
        return
    assert call(
        item["ref"], "org.a11y.atspi.Action", "DoAction", GLib.Variant("(i)", (0,))
    )[0], item["name"]


def key(value):
    input_("key", "--clearmodifiers", value)


def typed(value):
    input_("type", "--clearmodifiers", "--delay", "3", "--", value)


def capture(name):
    subprocess.run(
        ["import", "-window", window, str(out / f"{name}.png")], check=True, timeout=8
    )


def log_contains(value):
    return value in application_log.read_text(errors="replace")


def audio_requests():
    return application_log.read_text(errors="replace").count(
        "request=original-audio credential-free=true"
    )


def current_info_menu():
    # Row menus intentionally share this visible action label. Start at the
    # current Info heading and take its closest owning pane, never the window.
    ref = widget("О треке", "label")["ref"]
    scopes = []
    for depth in range(6):
        ref = prop(ref, ACCESS, "Parent")
        items = tree(ref)
        menus = [
            item
            for item in items
            if visible(item)
            and item["role"] == "button"
            and item["name"] == "Действия с треком"
        ]
        panel_close = any(
            visible(item)
            and item["name"] in ["Закрыть правую панель", "Закрыть сведения о треке"]
            for item in items
        )
        scopes.append(
            dict(ancestor=depth + 1, menu_count=len(menus), panel_close=panel_close)
        )
        (out / "native-info-scope.json").write_text(json.dumps(scopes, indent=2) + "\n")
        if menus:
            assert (
                len(menus) == 1 and panel_close
            ), "Info pane menu ownership is ambiguous"
            return menus[0]
    raise AssertionError("Current Info pane has no owned native menu")


def media_property(name):
    return session_bus.call_sync(
        "org.mpris.MediaPlayer2.io.github.tracerxbrhd.Karin",
        "/org/mpris/MediaPlayer2",
        "org.freedesktop.DBus.Properties",
        "Get",
        GLib.Variant("(ss)", ("org.mpris.MediaPlayer2.Player", name)),
        None,
        Gio.DBusCallFlags.NONE,
        3000,
        None,
    ).unpack()[0]


def media_snapshot():
    metadata = media_property("Metadata")
    return {
        "occurrence": metadata["mpris:trackid"],
        "status": media_property("PlaybackStatus"),
        "position": media_property("Position"),
        "volume": media_property("Volume"),
        "previous": media_property("CanGoPrevious"),
        "next": media_property("CanGoNext"),
    }


def playerctl(*arguments):
    subprocess.run(
        ["playerctl", "--player=io.github.tracerxbrhd.Karin", *arguments],
        check=True,
        stdout=subprocess.DEVNULL,
        timeout=5,
    )


def is_checked(item):
    return bool(call(item["ref"], ACCESS, "GetState")[0][0] & (1 << 4))


def system_style_control():
    return next(
        (item for item in tree() if visible(item)
         and item["role"] in ["radio", "radio button", "check box", "checkbox"]
         and item["name"] in ["Системный", "Стиль интерфейса: системный"]),
        None,
    )


def check_presentation():
    tab = wait(
        lambda: find("Персонализация", "tab") or find("Персонализация", "page tab"),
        "native Personalization tab",
    )
    click(tab)
    system = wait(system_style_control, "native System presentation")
    assert is_checked(system), "removed saved style did not fall back to System"
    karin = widget("Стиль интерфейса: Karin")
    assert not karin["states"][0] & (1 << 24), "unfinished Karin became available"
    assert not find("Liquid Glass"), "retired presentation remained in Preferences"


def close_preferences():
    key("Escape")
    wait(lambda: system_style_control() is None, "native Preferences closed")


def search_value():
    entry = widget("Поиск музыки", "search box")
    count = prop(entry["ref"], "org.a11y.atspi.Text", "CharacterCount")
    assert 0 <= count <= 1024, "Unexpected synthetic query length"
    # GTK 4.18 reports CharacterCount=5 but returns empty for GetText(0,-1).
    # Read its actual positive range, preserving the exact native query check.
    return call(
        entry["ref"],
        "org.a11y.atspi.Text",
        "GetText",
        GLib.Variant("(ii)", (0, count)),
    )[0]


def focused_search():
    def ready():
        entry = find("Поиск музыки", "search box")
        return entry and call(entry["ref"], ACCESS, "GetState")[0][0] & (1 << 12)

    wait(ready, "native Search keyboard focus")


def exercise_system_preferences():
    playerctl("volume", "0.43")
    wait(lambda: abs(media_property("Volume") - 0.43) < 0.001, "confirmed volume")
    before = media_snapshot()
    assert before["status"] == "Playing"
    key("ctrl+comma")
    check_presentation()
    capture("04a-system-preferences")
    close_preferences()
    widget("LRCLIB", "label")
    after = media_snapshot()
    assert after["occurrence"] == before["occurrence"]
    assert after["status"] == "Playing"
    assert after["position"] >= before["position"] - 200_000
    assert abs(after["volume"] - before["volume"]) < 0.001
    assert (after["previous"], after["next"]) == (before["previous"], before["next"])


def application_menu_items():
    menu = widget("Меню приложения", "menu")
    return [
        item for item in tree(menu["ref"], depth_first=True)
        if visible(item) and item["role"] in ("menu item", "check menu item")
    ]


def private_menu_item(items):
    # The main menu starts with updates and Preferences on every page. GTK
    # 4.14 can omit the accessible names of native model buttons.
    private = items[2]
    # AT-SPI state 41 is CHECKABLE. GTK can export the generic menu-item role
    # for a checkbox while still providing its checked state to assistive tools.
    assert private["states"][1] & (1 << 9)
    assert private["name"] in ("", "Скрывать активность в Discord")
    return private


def focus_menu_item(items, target):
    # GTK 4.14 exports empty model-button names. Follow native focus, which
    # skips disabled actions as a keyboard user moves through the menu.
    def focused_item():
        return next((item["ref"] for item in items
                     if call(item["ref"], ACCESS, "GetState")[0][0] & (1 << 12)), None)

    for _ in items:
        focused = wait(focused_item, "application menu focus")
        if focused == target:
            return
        key("Down")
        wait(lambda: not call(focused, ACCESS, "GetState")[0][0] & (1 << 12),
             "next application menu item")
    raise AssertionError("Application menu target did not receive native focus")


def enter_catalog_link(url):
    key("ctrl+o")
    entry = widget("Ссылка Яндекс Музыки")
    wait(lambda: call(entry["ref"], ACCESS, "GetState")[0][0] & (1 << 12),
         "catalog link entry focused")
    typed(url)


def exercise_discovery():
    def chart_row(name):
        return wait(lambda: find(name, "list item") or find(name, "list box row"), name)

    assert not log_contains("request=discovery-landing"), "Home requested the discovery feed"
    key("ctrl+4")
    personal = "Открыть плейлист: Original daily mix"
    widget("Для вас", "toggle button")
    widget("Подборки для вас", "heading")
    widget("Треки из ваших подборок", "heading")
    track_row("Original river song", "personal track shelf")
    widget("Новые релизы для вас", "heading")
    widget("Открыть альбом: Second Home recommendation", "button")
    click(widget("Жанры", "toggle button"))
    widget("Слушать «Джаз»", "button")
    click(widget("Рекомендации", "toggle button"))
    widget("Больше открытий", "heading")
    widget("Слушать «Новые открытия»", "button")
    assert not log_contains("request=discovery-chart"), "personal view requested the chart"
    assert not log_contains("request=discovery-mixes"), "personal view requested trending mixes"
    capture("00d-discovery-for-you")
    click(widget(personal, "button"))
    wait(lambda: not find(personal, "button"), "personal mix detail replaced discovery")
    widget("Original daily mix", "label")
    assert media_property("PlaybackStatus") == "Stopped", "opening a mix started playback"
    key("alt+Left")
    widget(personal, "button")
    click(widget("Слушать «Новые открытия»", "button"))
    wait(
        lambda: log_contains("request=discovery-wave-session")
        and media_property("PlaybackStatus") == "Playing"
        and media_property("Metadata").get("xesam:title") == "Original discovery song",
        "Wave scenario starts from the discovery card",
    )
    widget("Слушать «Новые открытия»", "button")
    click(widget("Сейчас играет: Original discovery song · Karin original recording", "button"))
    widget("Моя волна · Новые открытия", "label")
    key("Escape")
    wait(lambda: not find("Моя волна · Новые открытия", "label"), "closed Now Playing")
    playerctl("stop")
    wait(lambda: media_property("PlaybackStatus") == "Stopped", "discovery Wave stopped")

    click(widget("Тренды", "toggle button"))
    release = "Открыть альбом: First Home recommendation"
    widget(release, "button")
    widget("Открыть плейлист: Home recommendation playlist", "button")
    rank_one = "1 место: Original river song"
    rank_two = "2 место: Original lantern song"
    chart_row(rank_one)
    chart_row(rank_two)
    widget("Миксы", "heading")
    seasonal = "Открыть миксы: Original seasonal mixes"
    genre = "Открыть миксы: Original genre mixes"
    widget(genre, "button")
    capture("00e-discovery-trends")
    click(widget(seasonal, "button"))
    wait(lambda: log_contains("request=discovery-mix-tag"), "native mix tag loaded")
    widget("Original seasonal mixes", "label")
    click(widget("Открыть плейлист: Home recommendation playlist", "button"))
    widget("Home recommendation playlist", "label")
    # The title also exists in the loading shell. Its Back button is replaced
    # when the playlist arrives, so wait for the real playlist rows first.
    track_row("Original river song", "the opened recommendation playlist")
    click(widget("Назад к разделу «Что послушать»", "button"))
    widget("Original seasonal mixes", "label")
    widget("Открыть плейлист: Home recommendation playlist", "button")
    click(widget("Назад к разделу «Что послушать»", "button"))
    click(widget(genre, "button"))
    widget("Original genre mixes", "label")
    widget("Слушать «Джаз»", "button")
    assert media_property("PlaybackStatus") == "Stopped", "opening a mix started playback"
    click(widget("Назад к разделу «Что послушать»", "button"))
    click(widget(release, "button"))
    wait(lambda: not find(release, "button"), "album detail replaced discovery")
    widget("First Home recommendation", "label")
    key("alt+Left")
    chart_row(rank_one)

    click(widget("Весь чарт", "button"))
    wait(lambda: not find("Весь чарт", "button"), "full chart replaced discovery")
    widget("Original chart", "label")
    key("alt+Left")
    click(chart_row(rank_one))
    wait(
        lambda: media_property("PlaybackStatus") == "Playing"
        and media_property("Metadata").get("xesam:title") == "Original river song",
        "charted track uses shared playback",
    )
    playerctl("next")
    wait(
        lambda: media_property("PlaybackStatus") == "Playing"
        and media_property("Metadata").get("xesam:title") == "Original lantern song",
        "next follows chart position rather than response order",
    )
    playerctl("stop")
    wait(lambda: media_property("PlaybackStatus") == "Stopped", "chart playback stopped")
    click(widget("Главная", "toggle button"))
    widget("Варианты «Моей волны»", "label")


def exercise_catalog_links():
    enter_catalog_link("https://unrelated.invalid/track/47")
    widget("Поддерживаются ссылки на треки и альбомы.", "label")
    assert not widget("Открыть", "button")["states"][0] & (1 << 24)
    key("Escape")
    wait(lambda: not find("Ссылка Яндекс Музыки"), "catalog link dialog closed")

    enter_catalog_link("https://music.yandex.com/album/7/track/47?utm_source=fixture")
    key("Return")
    widget("Original lantern song", "label")
    assert media_property("PlaybackStatus") == "Stopped", "linked track started automatically"
    capture("00c-linked-track")
    key("alt+Left")
    wait(lambda: not find("Original lantern song", "label"), "back from the linked track")

    enter_catalog_link("karin-music://catalog/album/7")
    key("Return")
    widget("Original acceptance collection", "label")
    assert media_property("PlaybackStatus") == "Stopped", "linked album started automatically"
    capture("00d-linked-album")
    key("alt+Left")


def exercise_welcome(window_id):
    heading = "Ваша музыка — в Karin"
    sign_in = "Войти через Яндекс"
    scale = int(env.get("GDK_SCALE", "1"))
    for width, height, name in [(420, 720, "compact"), (1440, 900, "wide")]:
        input_("windowsize", "--sync", window_id, width * scale, height * scale)
        widget(heading, "label")
        widget("Войдите в аккаунт Яндекса, чтобы открыть свою музыкальную библиотеку")
        widget(sign_in, "button")
        assert not any(find(name, "toggle button") for name in NAVIGATION_TABS)
        assert not find("Поиск музыки", "search box")
        capture(f"welcome-{name}")

    key("ctrl+f")
    key("alt+2")
    widget(heading, "label")
    assert not find("Поиск музыки", "search box")
    assert not find("Диагностика", "label")
    click(widget("Меню приложения"))
    items = application_menu_items()
    assert len(items) == 7, "Signed-out menu must include the private listening and link actions"
    assert not is_checked(private_menu_item(items))
    key("Escape")

    login = widget(sign_in, "button")
    def focused():
        return bool(call(login["ref"], ACCESS, "GetState")[0][0] & (1 << 12))

    for _ in range(12):
        if focused():
            break
        key("Tab")
    assert focused(), "Welcome sign-in must be reachable by keyboard"
    key("Return")
    widget("Локальная проверка интерфейса: сетевой вход отключён.")
    capture("welcome-offline-login")
    click(widget("Закрыть", "button"))
    wait(lambda: not find("Локальная проверка интерфейса: сетевой вход отключён.") and focused(),
         "login sheet closed and welcome focus restored")
    key("ctrl+q")
    assert app.wait(timeout=12) == 0, "ordinary close failed"



def offline_cache_acceptance():
    global app, application_log, window
    binary_args = ["--application-fixture", "--offline-cache-acceptance"]

    def fixture_windows(nonce):
        return subprocess.run(
            ["xdotool", "search", "--onlyvisible", "--name", f"^Karin — original local acceptance fixture {nonce}$"],
            text=True,
            stdout=subprocess.PIPE,
            timeout=4,
        ).stdout.splitlines()

    def launch(filename, *, offline=False):
        global app, application_log, window
        startup_nonce = secrets.token_hex(16)
        assert not fixture_windows(startup_nonce), "fixture window already exists before launch"
        application_log = out / filename
        with application_log.open("x") as log:
            app = subprocess.Popen(
                launch_command(binary_args, offline=offline, startup_nonce=startup_nonce),
                env=env,
                stdout=log,
                stderr=subprocess.STDOUT,
            )

        def ready():
            assert app.poll() is None, "fixture launcher exited before its window was ready"
            namespace = None
            launcher_pid = None
            # A writer can be preempted before the terminating newline. Parse
            # only complete lines and keep waiting for the precise markers.
            with application_log.open(errors="replace") as log:
                for line in log:
                    if not line.endswith("\n"):
                        break
                    if line.startswith("Karin fixture process:"):
                        match = re.fullmatch(r"Karin fixture process: pid=(\d+) nonce=([a-f0-9]{32})\n", line)
                        assert match and match[2] == startup_nonce, "stale or invalid fixture process marker"
                        assert launcher_pid is None, "duplicate fixture process marker"
                        launcher_pid = int(match[1])
                    if line.startswith("Karin offline acceptance:"):
                        match = re.fullmatch(
                            r"(Karin offline acceptance: namespace=(net:\[\d+\]) interfaces=lo "
                            r"ipv4_routes=0 ipv6_addresses=0 loopback=unreachable) nonce=([a-f0-9]{32})\n",
                            line,
                        )
                        assert match and match[3] == startup_nonce, "stale or invalid offline startup marker"
                        assert match[2] != parent_network, "offline marker identifies the parent namespace"
                        assert namespace is None, "duplicate offline startup marker"
                        namespace = match
            if launcher_pid is None or (offline and namespace is None):
                return None
            if not args.flatpak_ref:
                assert launcher_pid == app.pid, "startup marker identifies a different process"
                proc = Path(f"/proc/{app.pid}")
                if not (proc / "exe").samefile(binary):
                    return None  # The launch shell may still be about to exec.
                if offline:
                    assert os.readlink(proc / "ns/net") == namespace[2], "application left the test namespace"

            # Flatpak can omit _NET_WM_PID. The explicit test composition
            # shows the current exec's nonce in its window under the private
            # display. The launch shell tests the namespace before that exec.
            windows = fixture_windows(startup_nonce)
            assert len(windows) <= 1, "more than one window belongs to the test launch"
            if not windows:
                return None
            return windows[0], app.pid, namespace[1] if namespace else None

        window, pid, marker = wait(ready, "new fixture process, window and network state")
        input_("windowfocus", "--sync", window)
        return pid, marker

    def mpris(name):
        try:
            return media_property(name)
        except GLib.Error:
            return None

    def confirmed_account():
        checkpoint = out / "config" / ".validated-original-fixture-account"
        if not checkpoint.is_file():
            return False
        preferences = json.loads(settings.read_text())["preferences"]
        return preferences["remember_login"] and not preferences.get("forget_pending", False)

    audio_root = out / "cache" / "io.github.tracerxbrhd.Karin" / "audio"
    track = "Original river song"
    online_pid, _ = launch("fixture-online.log")
    wait(confirmed_account, "account validated and remembered by ordinary session flow")
    open_liked_collection()
    click(track_row(track, "online saved favorites"))
    wait(lambda: mpris("PlaybackStatus") == "Playing" and audio_requests() >= 1,
         "online playback of original fixture recording")

    def complete_record():
        media_files = list(audio_root.rglob("media.bin"))
        if len(media_files) == 1:
            media = media_files[0]
            if (media.parent / "http").is_file() and (media.parent / "header").is_file():
                return media
        return None

    media = wait(complete_record, "ordinary whole MP3 cache publication")
    checksum = hashlib.sha256(media.read_bytes()).hexdigest()
    assert media.stat().st_size > 10000 and audio_requests() >= 2
    saved_position = wait(
        lambda: (position if (position := mpris("Position")) and position >= 1_500_000 else None),
        "online playback established a nonzero continuation",
    )
    key("ctrl+q")
    assert app.wait(timeout=12) == 0, "online process did not close normally"

    offline_pid, namespace_line = launch("fixture-offline.log", offline=True)
    assert offline_pid != online_pid, "offline run must start a new process"
    assert namespace_line, "offline run must confirm its network namespace"
    widget("Без сети доступна сохранённая коллекция.")
    wait(lambda: mpris("PlaybackStatus") == "Playing" and
         (mpris("Metadata") or {}).get("xesam:title") == track, "cold last track resumed automatically")
    resumed_position = wait(
        lambda: (position if (position := mpris("Position")) and position >= saved_position - 350_000 else None),
        "cold playback restored the last position",
    )
    wait(lambda: (mpris("Position") or 0) > resumed_position + 100_000,
         "automatically resumed offline position advanced")
    wait(lambda: log_contains("representation-validated"), "cache source confirms restored playback")
    capture("offline-cache-resumed")
    for tab in ("Главная", "Что послушать", "Плейлисты"):
        click(widget(tab, "toggle button"))
        widget("Офлайн-режим")
    widget("Сохранённые плейлисты", "button")
    click(widget("Поиск музыки", "button"))
    widget("Офлайн-режим")
    assert not find("Поиск музыки", "search box")
    capture("offline-navigation")
    click(widget("Моя коллекция", "toggle button"))
    assert mpris("PlaybackStatus") == "Playing", "offline navigation interrupted local playback"
    playerctl("stop")
    wait(lambda: mpris("PlaybackStatus") == "Stopped", "restored playback stopped before manual test")
    widget("Мне нравится", "button")
    widget("Мои плейлисты", "button")
    click(widget("Скачанное", "button"))
    widget("Доступен офлайн", "label")
    click(track_row(track, "offline downloads"))
    wait(lambda: mpris("PlaybackStatus") == "Playing", "offline GStreamer playback")
    position = mpris("Position")
    wait(lambda: (mpris("Position") or 0) > (position or 0) + 100_000,
         "offline decoded position advanced")
    wait(lambda: log_contains("representation-validated"), "native cache source confirms playback")
    assert audio_requests() == 0, "offline process reached its loopback provider"
    assert hashlib.sha256(media.read_bytes()).hexdigest() == checksum, "offline cache bytes changed"
    capture("offline-cache-playing")
    key("ctrl+q")
    assert app.wait(timeout=12) == 0, "offline process did not close normally"
    for logfile in ("fixture-online.log", "fixture-offline.log"):
        for line in (out / logfile).read_text(errors="replace").splitlines():
            if "Gdk-WARNING" in line and "gdk_frame_timings_submitted() called on submitted frame" in line:
                continue  # Xvfb can submit the same software-rendered frame twice.
            if args.flatpak_ref and "Gtk-WARNING" in line and "Unable to retrieve the Flatpak portal version" in line:
                continue  # The private test bus does not activate desktop portals.
            assert "-WARNING" not in line and "-CRITICAL" not in line, (logfile, line)
    result = dict(
        result="PASS", fixture="offline-cache-acceptance", real_account=False,
        package="flatpak" if args.flatpak_ref else "native",
        version=version, driver_sha256=driver_sha256,
        binary_sha256=hashlib.sha256((args.binary_artifact or binary).read_bytes()).hexdigest(),
        online_pid=online_pid, offline_pid=offline_pid,
        network=namespace_line, media_sha256=checksum, offline_media_requests=0,
        current_account_restored=True, downloads_available=True,
        automatic_resume=True, saved_position_us=saved_position, resumed_position_us=resumed_position,
        playback_source="cached-file", decoded_position_advanced=True,
    )
    (out / "receipt.json").write_text(json.dumps(result, ensure_ascii=False, indent=2) + "\n")
    print(json.dumps(result, ensure_ascii=False))


record = []
try:
    if registry is not None:
        subprocess.run(
            ["gdbus", "wait", "--session", "--timeout=5", "org.a11y.atspi.Registry"],
            check=True,
        )
    if args.offline_cache_acceptance:
        offline_cache_acceptance()
        raise SystemExit(0)
    startup = ["--ui-fixture"] if args.welcome_only else [
        "--application-fixture", "--open-link", "https://music.yandex.ru/track/46",
    ]
    app = subprocess.Popen(
        [str(binary), *startup],
        env={**env, "ADW_DEBUG_COLOR_SCHEME": f"prefer-{args.theme}"} if args.welcome_only else env,
        stdout=application_log.open("w"),
        stderr=subprocess.STDOUT,
    )
    window = wait(
        lambda: subprocess.run(
            [
                "xdotool",
                "search",
                "--onlyvisible",
                "--name",
                "^Karin$" if args.welcome_only else "^Karin — original local acceptance fixture$",
            ],
            text=True,
            stdout=subprocess.PIPE,
        )
        .stdout.strip()
        .splitlines(),
        "window",
    )[0]
    input_("windowfocus", "--sync", window)
    if args.welcome_only:
        exercise_welcome(window)
        record = dict(result="PASS", fixture="signed-out welcome and offline login", version=version,
                      driver_sha256=driver_sha256, theme=args.theme, scale=env.get("GDK_SCALE", "1"))
        (out / "receipt.json").write_text(json.dumps(record, ensure_ascii=False, indent=2) + "\n")
        print(json.dumps(record, ensure_ascii=False))
        raise SystemExit(0)
    widget("Моя коллекция", "toggle button")
    widget("Original river song", "label")
    wait(lambda: not find("Ссылка откроется после входа в аккаунт."),
         "catalog link sign-in notice cleared after validation")
    assert media_property("PlaybackStatus") == "Stopped", "startup link started playback"
    key("alt+Left")
    wait(lambda: not find("Original river song", "label"), "back from the startup track")
    default_wave = widget("Моя волна", "button")
    widget("Варианты «Моей волны»", "label")
    preset = widget("Незнакомое", "button")
    assert not prop(default_wave["ref"], ACCESS, "Description")
    assert not prop(preset["ref"], ACCESS, "Description")
    assert log_contains("request=home-wave-settings")
    assert not log_contains("request=home-wave-session"), "Home started a station on arrival"
    assert not find("First Home recommendation", "button")
    assert not find("Home recommendation playlist", "button")
    assert not find("Продолжить слушать") and not find("Сценарии Волны")
    capture("00-startup")
    exercise_discovery()
    requests_before_wave = audio_requests()
    click(preset)
    wait(
        lambda: log_contains(
            "request=home-wave-session seeds=user:onyourwave,settingDiversity:discover"
        ),
        "advertised Home preset sent its exact Wave seed",
    )
    wait(lambda: audio_requests() > requests_before_wave, "tuned Wave requested audio")
    wait(
        lambda: media_property("PlaybackStatus") == "Playing"
        and media_property("Metadata").get("xesam:title") == "Original Wave song"
        and media_property("Position") > 0,
        "tuned Wave audio advances through the ordinary player",
    )
    wait(
        lambda: log_contains("event=home-wave-track-started"),
        "tuned Wave reported the actual track start",
    )
    wait(
        lambda: prop(preset["ref"], ACCESS, "Description") == "Текущий режим",
        "the admitted tuned Wave is highlighted",
    )
    assert not prop(default_wave["ref"], ACCESS, "Description")
    click(widget("Сейчас играет: Original Wave song · Karin original recording", "button"))
    widget("Моя волна · Незнакомое", "label")
    key("Escape")
    wait(lambda: not find("Моя волна · Незнакомое", "label"), "closed Now Playing")
    playerctl("stop")
    wait(lambda: media_property("PlaybackStatus") == "Stopped", "tuned Wave stopped")
    wait(
        lambda: not prop(widget("Незнакомое", "button")["ref"], ACCESS, "Description"),
        "stopping Wave removed its highlight",
    )
    exercise_catalog_links()
    # Release metadata must reach the actual native About dialog, not just CLI.
    click(widget("Меню приложения"))
    menu_items = application_menu_items()
    assert len(menu_items) == 10, "Unexpected application menu structure"
    assert all(item["name"] != "Диагностика" for item in menu_items)
    private = private_menu_item(menu_items)
    assert not is_checked(private)
    focus_menu_item(menu_items, private["ref"])
    key("Return")
    wait(lambda: not find("Меню приложения", "menu"), "application menu closed")
    click(widget("Меню приложения"))
    menu_items = application_menu_items()
    assert is_checked(private_menu_item(menu_items)), "Private listening checkbox did not report checked state"
    target = menu_items[-2]["ref"]  # About precedes Quit in this menu.
    assert all(item["states"][0] & (1 << 24) for item in menu_items[-2:]), "About/Quit unavailable"
    focus_menu_item(menu_items, target)
    key("Return")
    application_version = version.splitlines()[0].removeprefix("Karin ")
    widget(application_version)
    widget("Karin contributors")
    capture("00b-about")
    key("Escape")
    wait(lambda: not find(application_version), "native About closed")
    click(widget("Моя коллекция", "toggle button"))
    widget("Моя коллекция", "label")
    widget("Мне нравится", "button")
    track_row("Original river song", "collection overview")
    playlist = "Открыть плейлист: Original fixture playlist · 2 трека"
    widget(playlist, "button")
    capture("01a-collection")
    click(widget("Мои плейлисты", "button"))
    widget("Понравившиеся плейлисты", "label")
    widget(playlist, "button")
    open_liked_collection()
    # The actual library has arrived from the authenticated loopback request.
    row = track_row("Original river song", "liked page")
    capture("01-library")
    requests_before_liked = audio_requests()
    click(row)
    wait(
        lambda: audio_requests() > requests_before_liked,
        "real GStreamer source request for the liked track",
    )
    wait(lambda: media_property("PlaybackStatus") == "Playing", "MPRIS confirms playback")
    click(widget("Сейчас играет: Original river song · Karin original recording", "button"))
    widget("Понравившиеся треки", "label")
    key("Escape")
    wait(lambda: not find("Понравившиеся треки", "label"), "closed Now Playing")
    playing = media_snapshot()
    enter_catalog_link("https://music.yandex.ru/track/47")
    key("Return")
    widget("Original lantern song", "label")
    after_link = media_snapshot()
    for field in ("occurrence", "status", "volume", "previous", "next"):
        assert after_link[field] == playing[field], f"linked track altered MPRIS {field}"
    key("alt+Left")
    widget("Мне нравится", "label")
    # Footer Lyrics is reached through an ordinary accessible button.
    lyrics = wait(
        lambda: next(
            (
                x
                for x in tree()
                if visible(x) and x["role"] == "toggle button" and "Текст" in x["name"]
            ),
            None,
        ),
        "footer lyrics button",
    )
    click(lyrics)
    wait(
        lambda: log_contains("stage=data provider=yandex source=yandex type=TEXT"),
        "Yandex TEXT through service",
    )
    external = widget("Найти синхронизированный текст", "button")
    widget("Без синхронизации", "label")
    assert not log_contains("request=lrclib") and not log_contains(
        "stage=request provider=lrclib"
    ), "external request before consent"
    capture("02-text-no-sync")
    click(external)
    cancel = widget("Отмена", "button")
    click(cancel)
    wait(lambda: not find("Искать", "button"), "cancelled consent closed")
    assert not log_contains("request=lrclib") and not log_contains(
        "stage=request provider=lrclib"
    ), "cancelled consent sent metadata"
    click(widget("Найти синхронизированный текст", "button"))
    remember = wait(
        lambda: next(
            (
                x
                for x in tree()
                if visible(x)
                and x["role"] in ["checkbox", "check box"]
                and x["name"].startswith(
                    "Автоматически искать синхронизированный текст"
                )
            ),
            None,
        ),
        "remember external consent",
    )
    capture("02b-explicit-consent")
    # GtkCheckButton exposes its checked state but these GTK releases omit
    # its AT-SPI Action. Reach it through the actual native keyboard chain.
    for _ in range(12):
        if call(remember["ref"], ACCESS, "GetState")[0][0] & (1 << 12):
            break
        key("Tab")
        time.sleep(0.04)
    assert call(remember["ref"], ACCESS, "GetState")[0][0] & (
        1 << 12
    ), "consent checkbox keyboard focus"
    key("space")
    wait(
        lambda: call(remember["ref"], ACCESS, "GetState")[0][0] & (1 << 4),
        "explicit remembered consent checked",
    )
    click(widget("Искать", "button"))
    wait(
        lambda: log_contains("stage=data provider=lrclib source=lrclib type=LRC"),
        "actual LRCLIB parsing",
    )
    wait(
        lambda: log_contains(
            "stage=clock state=playing position=true synchronized=true mapped=true active=true"
        ),
        "actual player attachment",
    )
    # Seek with the system's actual transport, then observe a natural boundary.
    subprocess.run(
        ["playerctl", "--player=io.github.tracerxbrhd.Karin", "position", "0"],
        check=True,
        stdout=subprocess.DEVNULL,
    )
    capture("03-lrc")
    wait(
        lambda: log_contains("stage=paint category=intermediate"),
        "painted size transition",
    )
    wait(
        lambda: log_contains("stage=presentation category=completed"),
        "completed presentation",
    )
    assert not find("Караоке", "label"), "redundant synchronized status remained"
    widget("LRCLIB", "label")
    capture("04-lrc-after-natural-transition")
    exercise_system_preferences()
    # Keep the short fixture track from reaching EOS while its Info menu is open.
    # A real track change correctly closes that menu and switches its selection.
    assert media_snapshot()["occurrence"] == playing["occurrence"]
    playerctl("position", "0")
    # The current occurrence's ordinary Info menu must bind the same player.
    info = wait(
        lambda: next(
            (
                x
                for x in tree()
                if visible(x)
                and x["role"] == "button"
                and x["name"].startswith("Сведения о треке: Original river song")
            ),
            None,
        ),
        "current track info",
    )
    click(info)
    click(current_info_menu())
    # GTK model-button menu items expose no Name on these runtime versions.
    # The Info menu has the Wave action, three queue actions, Copy Link and Lyrics.
    # Prove its six mapped entries, save its actual painted labels, and drive
    # that native menu with the keyboard as a user does.
    wait(
        lambda: len([x for x in tree() if visible(x) and x["role"] == "menu item"])
        == 6,
        "current Info menu",
    )
    capture("04b-info-menu")
    key("Home")
    for _ in range(5):
        key("Down")
    key("Return")
    widget("LRCLIB", "label")
    wait(
        lambda: log_contains(
            "stage=clock state=playing position=true synchronized=true mapped=true active=true"
        ),
        "Track Info Lyrics clock",
    )
    capture("04b-info-lyrics")
    # Global search opens one bounded field and preserves the originating list.
    click(widget("Поиск музыки", "button"))
    search = widget("Поиск музыки", "search box")
    focused_search()
    tabs = [
        x
        for x in tree()
        if visible(x)
        and x["role"] == "toggle button"
        and x["name"] in NAVIGATION_TABS
    ]
    assert not tabs, "navigation tabs remained visible beside the field"
    assert search["bounds"][2] < 500, "search expanded over header"
    capture("05-search-open")
    typed("river")
    key("Return")
    wait(
        lambda: log_contains("operation=search outcome=success"),
        "search results through MusicService fixture",
    )
    capture("06-search-results")
    key("ctrl+a")
    key("BackSpace")
    click(widget("Поиск музыки", "search box"))
    assert find("Закрыть поиск", "button"), "empty field unexpectedly closed"
    key("Escape")
    widget("Моя коллекция", "toggle button")
    assert not find("Поиск музыки", "search box"), "Escape retained entry"
    capture("07-search-closed")
    key("ctrl+f")
    widget("Поиск музыки", "search box")
    geometry = subprocess.check_output(
        ["xdotool", "getwindowgeometry", "--shell", window], text=True
    )
    geom = dict(line.split("=", 1) for line in geometry.splitlines() if "=" in line)
    input_(
        "mousemove",
        int(geom["X"]) + int(geom["WIDTH"]) // 2,
        int(geom["Y"]) + 120 * int(env.get("GDK_SCALE", "1")),
        "click",
        "1",
    )
    widget("Моя коллекция", "toggle button")
    capture("08-search-outside-closed")
    key("ctrl+q")
    assert app.wait(timeout=12) == 0, "ordinary close failed"
    saved = json.loads(settings.read_text())
    assert (
        saved["preferences"]["lyrics_external_auto"] is True
    ), "explicit preference was not saved"
    assert saved["preferences"]["ui_style"] == "system", "legacy style was not normalized"
    assert saved["preferences"]["appearance"] == args.theme, "color scheme changed"
    assert saved["preferences"]["remember_login"] is False, "login preference changed"
    # A fresh process with the same private synthetic profile must use that
    # exact consent preference. The account is freshly validated again.
    application_log = out / "application-restart.log"
    app = subprocess.Popen(
        [str(binary), "--application-fixture"],
        env=env,
        stdout=application_log.open("w"),
        stderr=subprocess.STDOUT,
    )
    window = wait(
        lambda: subprocess.run(
            [
                "xdotool",
                "search",
                "--onlyvisible",
                "--name",
                "^Karin — original local acceptance fixture$",
            ],
            text=True,
            stdout=subprocess.PIPE,
        )
        .stdout.strip()
        .splitlines(),
        "restart window",
    )[0]
    input_("windowfocus", "--sync", window)
    click(widget("Меню приложения"))
    assert not is_checked(private_menu_item(application_menu_items()))
    key("Escape")
    key("ctrl+comma")
    check_presentation()
    capture("09a-restart-style-preference")
    close_preferences()
    open_liked_collection()
    row = track_row("Original river song", "liked page after restart")
    click(row)
    click(widget("Текст песни", "toggle button"))
    wait(
        lambda: log_contains("stage=data provider=lrclib source=lrclib type=LRC"),
        "remembered preference in fresh process",
    )
    assert log_contains(
        "stage=consent remembered=true"
    ), "saved permission was not used"
    assert not find("Искать", "button"), "restart presented a new consent prompt"
    assert not find(
        "Найти синхронизированный текст?"
    ), "restart presented consent again"
    capture("09-restart-automatic-lrc")
    key("ctrl+q")
    assert app.wait(timeout=12) == 0
    record = dict(
        result="PASS",
        driver_sha256=driver_sha256,
        binary_sha256=hashlib.sha256(
            (args.binary_artifact or binary).read_bytes()
        ).hexdigest(),
        version=version,
        ordinary_executable=True,
        native_about_version_checked=True,
        catalog_links_keyboard_activation_and_no_autoplay=True,
        catalog_links_preserve_active_playback=True,
        remembered_consent_after_restart=True,
        theme=args.theme,
        style="system",
        legacy_style_migrated=True,
        system_and_reserved_karin_checked=True,
        color_scheme_preserved_after_restart=True,
        preferences_preserve_playback=True,
        user_events="native AT-SPI Click + XTest input",
        original_local_audio=True,
        home_wave_preset_seed="settingDiversity:discover",
        home_wave_preset_audio_played_and_stopped=True,
        discovery_uses_account_feed_and_ranked_chart_playback=True,
        yandex_text_then_explicit_consent_then_lrclib=True,
        search_uses_music_service_fixture=True,
        real_account=False,
        physical_fedora=False,
        scale=env.get("GDK_SCALE", "1"),
        renderer=env.get("GSK_RENDERER", "default"),
    )
    (out / "receipt.json").write_text(
        json.dumps(record, ensure_ascii=False, indent=2) + "\n"
    )
    print(json.dumps(record, ensure_ascii=False))
finally:
    if app is not None and app.poll() is None:
        app.terminate()
        try:
            app.wait(timeout=10)
        except subprocess.TimeoutExpired:
            app.kill()
            app.wait()
    if registry is not None:
        registry.terminate()
        try:
            registry.wait(timeout=5)
        except subprocess.TimeoutExpired:
            registry.kill()
            registry.wait()
