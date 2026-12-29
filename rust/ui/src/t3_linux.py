"""Run one T3 Code thread in a private WebKitGTK window."""

import json
import os
import socket
import sys
from urllib.parse import urlsplit

# Rust passes the listener in the unused stdout slot. Keep it alive through
# GTK shutdown, even if Ghosthub quits while a request is in flight.
reservation = socket.fromfd(1, socket.AF_INET, socket.SOCK_STREAM)
os.dup2(2, 1)
host, port = reservation.getsockname()
origin = f"http://127.0.0.1:{port}"
request = json.loads(sys.stdin.buffer.readline())
if host != "127.0.0.1" or not request["url"].startswith(origin + "/"):
    sys.exit(1)

try:
    import gi

    gi.require_version("Gtk", "3.0")
    gi.require_version("Gdk", "3.0")
    gi.require_version("WebKit2", "4.1")
    gi.require_version("Soup", "3.0")
    from gi.repository import Gdk, GLib, Gtk, Soup, WebKit2
except (ImportError, ValueError):
    sys.exit(2)

context = WebKit2.WebContext.new_ephemeral()
data = context.get_website_data_manager()
# Cookies don't distinguish ports. Route every other destination, including
# subresources and WebSockets, to a reserved socket that never accepts.
blocked = socket.socket()
blocked.bind((host, 0))
settings = WebKit2.NetworkProxySettings.new(
    f"http://{host}:{blocked.getsockname()[1]}", [f"{host}:{port}"]
)
data.set_network_proxy_settings(WebKit2.NetworkProxyMode.CUSTOM, settings)
view = WebKit2.WebView.new_with_context(context)
view.get_user_content_manager().add_script(
    WebKit2.UserScript.new(
        request["script"],
        WebKit2.UserContentInjectedFrames.TOP_FRAME,
        WebKit2.UserScriptInjectionTime.START,
        None,
        None,
    )
)
window = Gtk.Window(title=f"T3 Code · {request['host']} · Ghosthub")
window.set_default_size(1100, 800)
window.add(view)
window.connect("destroy", lambda *_: Gtk.main_quit())
GLib.io_add_watch(0, GLib.IO_HUP | GLib.IO_ERR, lambda *_: Gtk.main_quit())
exit_code = 0


def decide_policy(_, decision, kind):
    if kind == WebKit2.PolicyDecisionType.RESPONSE:
        return False
    url = decision.get_navigation_action().get_request().get_uri()
    if kind == WebKit2.PolicyDecisionType.NAVIGATION_ACTION and url.startswith(origin + "/"):
        return False
    decision.ignore()
    return True


def location_changed(page, _):
    if urlsplit(page.get_uri() or "").path == "/pair":
        failed()


def key_pressed(_, event):
    if event.state & Gtk.accelerator_get_default_mod_mask() != Gdk.ModifierType.CONTROL_MASK:
        return False
    if event.keyval == Gdk.KEY_w:
        window.close()
    elif event.keyval == Gdk.KEY_r:
        view.reload()
    else:
        return False
    return True


def load_failed(_view, _event, _uri, error):
    # A replacement load and a navigation we deliberately ignored both
    # interrupt the old load. Suppress WebKit's default error page too.
    if error.matches(WebKit2.NetworkError.quark(), WebKit2.NetworkError.CANCELLED):
        return True
    if error.matches(
        WebKit2.PolicyError.quark(),
        WebKit2.PolicyError.FRAME_LOAD_INTERRUPTED_BY_POLICY_CHANGE,
    ):
        return True
    return failed()


def failed(*_):
    global exit_code
    exit_code = 1
    Gtk.main_quit()
    return True


def signed_in(manager, result):
    try:
        if manager.add_cookie_finish(result):
            view.load_uri(request["url"])
            window.show_all()
            return
    except GLib.Error:
        pass
    failed()


window.connect("key-press-event", key_pressed)
view.connect("web-process-terminated", failed)
view.connect("load-failed", load_failed)
view.connect("decide-policy", decide_policy)
view.connect("notify::uri", location_changed)
session = request["cookie"]
cookie = Soup.Cookie.new(session["name"], session["value"], host, session["path"] or "/", -1)
cookie.set_http_only(True)
cookie.set_secure(session["secure"])
context.get_cookie_manager().add_cookie(cookie, None, signed_in)
Gtk.main()
sys.exit(exit_code)
