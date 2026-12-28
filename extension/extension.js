import Clutter from 'gi://Clutter';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import Meta from 'gi://Meta';
import Pango from 'gi://Pango';
import Shell from 'gi://Shell';
import St from 'gi://St';

import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';

const NAME = 'io.github.golem_desktop.golem';
const PATH = '/io/github/golem_desktop/golem';
const IFACE = 'io.github.golem_desktop.golem.Overlay';

const LIVE_NAME = `${NAME}.Live`;
const LIVE_PATH = `${PATH}/Live`;
const LIVE_IFACE = `${NAME}.Live`;

const MARGIN = 16;
// Below the buttons of a maximised window.
const TOP = 56;
const FADE = 150;
const BARS = [0.45, 0.75, 1, 0.75, 0.45];
const COLORS = {
    listening: '#f43f5e',
    speaking: '#34d399',
    error: '#fbbf24',
    ready: '#94a3b8',
};

function call(name, path, iface, method, args, onReply = null) {
    Gio.DBus.session.call(
        name, path, iface, method, args, null,
        Gio.DBusCallFlags.NO_AUTO_START, -1, null,
        (bus, result) => {
            try {
                const reply = bus.call_finish(result);
                onReply?.(reply);
            } catch (e) {
                // The daemon is off, or just quit.
                if (!Gio.DBusError.is_remote_error(e))
                    logError(e);
            }
        });
}

function wrapped(styleClass) {
    const label = new St.Label({style_class: styleClass, x_expand: true});
    label.clutter_text.set({
        line_wrap: true,
        line_wrap_mode: Pango.WrapMode.WORD_CHAR,
        ellipsize: Pango.EllipsizeMode.NONE,
    });
    return label;
}

class Card {
    constructor(onClick) {
        this.actor = new St.Button({style_class: 'golem-card', visible: false, opacity: 0});
        this.actor.connect('clicked', onClick);

        this._dot = new St.Widget({
            style_class: 'golem-dot',
            y_align: Clutter.ActorAlign.CENTER,
        });
        this._bars = new St.BoxLayout({style_class: 'golem-bars', visible: false});
        for (const _ of BARS) {
            this._bars.add_child(new St.Widget({
                style_class: 'golem-bar',
                style: `background-color: ${COLORS.listening};`,
                y_expand: true,
                y_align: Clutter.ActorAlign.CENTER,
            }));
        }
        this._title = wrapped('golem-title');
        this._heard = wrapped('golem-heard');
        this._answer = wrapped('golem-answer');

        const header = new St.BoxLayout({style_class: 'golem-header'});
        header.add_child(this._dot);
        header.add_child(this._bars);
        header.add_child(this._title);

        const text = new St.BoxLayout({orientation: Clutter.Orientation.VERTICAL});
        text.add_child(this._answer);
        this._view = new St.ScrollView({
            style_class: 'golem-answer-view',
            hscrollbar_policy: St.PolicyType.NEVER,
            vscrollbar_policy: St.PolicyType.EXTERNAL,
            child: text,
        });
        // What is being said now is at the end.
        const scroll = this._view.vadjustment;
        scroll.connect('changed', () => {
            scroll.value = scroll.upper - scroll.page_size;
        });

        const box = new St.BoxLayout({
            style_class: 'golem-card-box',
            orientation: Clutter.Orientation.VERTICAL,
            x_expand: true,
        });
        box.add_child(header);
        box.add_child(this._heard);
        box.add_child(this._view);
        this.actor.set_child(box);

        this._corner = 'top-right';
        this.actor.connect('notify::size', () => this.place());
    }

    place() {
        const monitor = Main.layoutManager.primaryMonitor;
        if (!monitor)
            return;
        const area = Main.layoutManager.getWorkAreaForMonitor(monitor.index);
        const {scaleFactor} = St.ThemeContext.get_for_stage(global.stage);
        const free = area.width - this.actor.width;
        const x = {
            'top-left': MARGIN * scaleFactor,
            'top': free / 2,
            'top-right': free - MARGIN * scaleFactor,
        }[this._corner];
        this.actor.set_position(Math.round(area.x + x), area.y + TOP * scaleFactor);
    }

    show(view) {
        if (!view.shown) {
            this.hide();
            return;
        }
        const listening = view.state === 'listening';
        this._bars.visible = listening;
        this._dot.visible = !listening;
        if (listening) {
            const {scaleFactor} = St.ThemeContext.get_for_stage(global.stage);
            this._bars.get_children().forEach((bar, i) => {
                bar.height = Math.round((4 + 16 * view.level * BARS[i]) * scaleFactor);
            });
        }
        if (view.state !== this._state) {
            this._state = view.state;
            this._dot.style = `background-color: ${COLORS[view.state] ?? '#22d3ee'};`;
            this._pulse(!['ready', 'error', 'listening'].includes(view.state));
        }
        for (const [label, text] of [
            [this._title, view.title],
            [this._heard, view.heard],
            [this._answer, view.answer.trim()],
        ]) {
            if (label.text !== text)
                label.text = text;
        }
        this._heard.visible = view.heard !== '';
        this._view.visible = view.answer !== '';
        this.actor.accessible_name = view.answer || view.title;
        this._corner = view.corner;
        this.place();
        if (!this._shown) {
            this._shown = true;
            this.actor.remove_transition('opacity');
            this.actor.show();
            this.actor.ease({opacity: 255, duration: FADE});
        }
    }

    hide() {
        if (!this._shown)
            return;
        this._shown = false;
        this._state = null;
        this._dot.remove_all_transitions();
        this.actor.ease({
            opacity: 0,
            duration: FADE,
            onComplete: () => this.actor.hide(),
        });
    }

    _pulse(on) {
        this._dot.remove_all_transitions();
        this._dot.opacity = 255;
        if (on) {
            this._dot.ease({
                opacity: 90,
                duration: 550,
                mode: Clutter.AnimationMode.EASE_IN_OUT_SINE,
                repeatCount: -1,
                autoReverse: true,
            });
        }
    }
}

// Tells `golem --live`, which the user let in through the portal, what windows are open.
class Windows {
    constructor() {
        this._signal = Gio.DBus.session.signal_subscribe(
            LIVE_NAME, LIVE_IFACE, 'Request', LIVE_PATH, null, Gio.DBusSignalFlags.NONE,
            (_bus, _sender, _path, _iface, _signal, args) => this._answer(...args.deepUnpack()));
        this._watch = Gio.bus_watch_name(
            Gio.BusType.SESSION, LIVE_NAME, Gio.BusNameWatcherFlags.NONE,
            () => this._call('Attach'), null);
    }

    destroy() {
        this._call('Detach');
        Gio.bus_unwatch_name(this._watch);
        Gio.DBus.session.signal_unsubscribe(this._signal);
    }

    _answer(id, request) {
        const {op, id: target} = JSON.parse(request);
        const windows = global.display.get_tab_list(Meta.TabList.NORMAL_ALL, null);
        if (op === 'activate') {
            const window = windows.find(w => w.get_id() === target);
            if (window)
                Main.activateWindow(window);
        }
        if (op === 'redraw')
            global.stage.queue_redraw();
        const tracker = Shell.WindowTracker.get_default();
        const list = windows.map(w => {
            const {x, y, width, height} = w.get_frame_rect();
            return {
                id: w.get_id(),
                app: tracker.get_window_app(w)?.get_name() ?? w.get_wm_class() ?? '',
                title: w.get_title() ?? '',
                workspace: w.get_workspace().index() + 1,
                focused: w.has_focus(),
                minimized: w.minimized,
                rect: [x, y, width, height],
            };
        });
        this._call('Reply', new GLib.Variant('(us)', [id, JSON.stringify(list)]));
    }

    _call(method, args = null) {
        call(LIVE_NAME, LIVE_PATH, LIVE_IFACE, method, args);
    }
}

export default class GolemExtension extends Extension {
    enable() {
        this._card = new Card(() => this._call('Stop'));
        Main.layoutManager.addTopChrome(this._card.actor);
        this._monitors = Main.layoutManager.connect('monitors-changed', () => this._card.place());
        this._signal = Gio.DBus.session.signal_subscribe(
            NAME, IFACE, 'View', PATH, null, Gio.DBusSignalFlags.NONE,
            (_bus, _sender, _path, _iface, _signal, args) => this._draw(args));
        this._watch = Gio.bus_watch_name(
            Gio.BusType.SESSION, NAME, Gio.BusNameWatcherFlags.NONE,
            () => this._call('Attach', args => this._draw(args)),
            () => this._card?.hide());
        this._windows = new Windows();
    }

    disable() {
        this._windows.destroy();
        this._windows = null;
        this._call('Detach');
        Gio.bus_unwatch_name(this._watch);
        Gio.DBus.session.signal_unsubscribe(this._signal);
        Main.layoutManager.disconnect(this._monitors);
        this._card.actor.destroy();
        this._card = null;
    }

    _draw(args) {
        this._card?.show(JSON.parse(args.deepUnpack()[0]));
    }

    _call(method, onReply = null) {
        call(NAME, PATH, IFACE, method, null, onReply);
    }
}
