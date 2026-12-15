import Clutter from 'gi://Clutter';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import Pango from 'gi://Pango';
import St from 'gi://St';

import * as Main from 'resource:///org/gnome/shell/ui/main.js';

import { HAS_CLUTTER_CONTROLLERS, makeBoxLayout } from './utils.js';

let TOOLTIP_BROWSE_ID = 0;
let TOOLTIP_BROWSE_MODE = false;

export default class Tooltip {
    constructor(params) {
        Object.assign(this, params);

        this._bin = null;
        this._hoverTimeoutId = 0;
        this._showing = false;

        this._destroyId = this.parent.connect('destroy', this.destroy.bind(this));
        this._hoverId = this.parent.connect('notify::hover', this._onHover.bind(this));

        if (HAS_CLUTTER_CONTROLLERS) {
            const clickGesture = new Clutter.ClickGesture();
            clickGesture.set_recognize_on_press(true);
            clickGesture.connect('recognize', this._hide.bind(this));
            this.parent.add_action(clickGesture);
        } else {
            this._buttonPressEventId = this.parent.connect(
                'button-press-event',
                this._hide.bind(this),
            );
        }
    }

    get custom() {
        return this._custom ?? null;
    }

    set custom(actor) {
        this._custom = actor;
        this._markup = null;
        this._text = null;
        if (this._showing)
            this._show();
    }

    get gicon() {
        return this._gicon ?? null;
    }

    set gicon(gicon) {
        this._gicon = gicon;
        if (this._showing)
            this._show();
    }

    get icon() {
        return this.gicon ? this.gicon.name : null;
    }

    set icon(iconName) {
        this.gicon = iconName ? new Gio.ThemedIcon({ name: iconName }) : null;
    }

    get markup() {
        return this._markup ?? null;
    }

    set markup(text) {
        this._markup = text;
        this._text = null;
        if (this._showing)
            this._show();
    }

    get text() {
        return this._text ?? null;
    }

    set text(text) {
        this._markup = null;
        this._text = text;
        if (this._showing)
            this._show();
    }

    get x_offset() {
        return this._x_offset ?? 0;
    }

    set x_offset(offset) {
        this._x_offset = Number.isInteger(offset) ? offset : 0;
    }

    get y_offset() {
        return this._y_offset ?? 0;
    }

    set y_offset(offset) {
        this._y_offset = Number.isInteger(offset) ? offset : 0;
    }

    _show() {
        if (this.text === null && this.markup === null && this.custom === null)
            return this._hide();

        if (this._bin === null) {
            this._bin = new St.Bin({
                style_class: 'osd-window armada-tooltip',
                opacity: 0,
            });

            if (this.custom) {
                this._bin.child = this.custom;
            } else {
                const box = makeBoxLayout(false);
                if (this.gicon) {
                    box.icon = new St.Icon({
                        gicon: this.gicon,
                        y_align: Clutter.ActorAlign.START,
                    });
                    box.add_child(box.icon);
                }

                this.label = new St.Label({ text: this.markup || this.text });
                this.label.clutter_text.line_wrap = true;
                this.label.clutter_text.line_wrap_mode = Pango.WrapMode.WORD;
                this.label.clutter_text.ellipsize = Pango.EllipsizeMode.NONE;
                this.label.clutter_text.use_markup = Boolean(this.markup);
                box.add_child(this.label);
                this._bin.child = box;
            }

            Main.layoutManager.addTopChrome(this._bin);
        } else if (this.custom) {
            this._bin.child = this.custom;
        } else {
            const box = this._bin.child;
            if (box.icon) {
                box.icon.destroy();
                box.icon = null;
            }

            if (this.gicon) {
                box.icon = new St.Icon({
                    gicon: this.gicon,
                    y_align: Clutter.ActorAlign.START,
                });
                box.insert_child_at_index(box.icon, 0);
            }

            this.label.clutter_text.text = this.markup || this.text;
            this.label.clutter_text.use_markup = Boolean(this.markup);
        }

        const [parentX, parentY] = this.parent.get_transformed_position();
        const [, natW] = this._bin.get_preferred_width(-1);
        const [, natH] = this._bin.get_preferred_height(natW);
        const binW = Math.max(this._bin.width || 0, natW);
        const binH = Math.max(this._bin.height || 0, natH);

        let x = Math.round(parentX + (this.parent.width / 2) - (binW / 2)) + this.x_offset;
        let y = Math.round(parentY + this.parent.height + 6) + this.y_offset;

        const monitor = Main.layoutManager.findMonitorForActor(this.parent);
        if (monitor) {
            const workArea = Main.layoutManager.getWorkAreaForMonitor(monitor.index);
            const margin = 8;
            if (y + binH + margin > workArea.y + workArea.height)
                y = Math.round(parentY - binH - 6) + this.y_offset;

            x = Math.max(workArea.x + margin, Math.min(x, workArea.x + workArea.width - binW - margin));
            y = Math.max(workArea.y + margin, Math.min(y, workArea.y + workArea.height - binH - margin));
        }

        if (this._showing) {
            this._bin.ease({
                x,
                y,
                duration: 150,
                mode: Clutter.AnimationMode.EASE_OUT_QUAD,
            });
        } else {
            this._bin.set_position(x, y);
            this._bin.ease({
                opacity: 232,
                duration: 150,
                mode: Clutter.AnimationMode.EASE_OUT_QUAD,
            });
            this._showing = true;
        }

        TOOLTIP_BROWSE_MODE = true;
        if (TOOLTIP_BROWSE_ID) {
            GLib.source_remove(TOOLTIP_BROWSE_ID);
            TOOLTIP_BROWSE_ID = 0;
        }

        if (this._hoverTimeoutId) {
            GLib.source_remove(this._hoverTimeoutId);
            this._hoverTimeoutId = 0;
        }
    }

    _hide() {
        const bin = this._bin;
        this._bin = null;

        if (bin) {
            bin.remove_all_transitions();
            bin.ease({
                opacity: 0,
                duration: 100,
                mode: Clutter.AnimationMode.EASE_OUT_QUAD,
                onComplete: () => {
                    if (bin.get_parent())
                        Main.layoutManager.removeChrome(bin);
                    if (this.custom && bin.get_child() === this.custom)
                        bin.remove_child(this.custom);
                    bin.destroy();
                },
            });
        }

        if (TOOLTIP_BROWSE_ID) {
            GLib.source_remove(TOOLTIP_BROWSE_ID);
            TOOLTIP_BROWSE_ID = 0;
        }
        TOOLTIP_BROWSE_ID = GLib.timeout_add(GLib.PRIORITY_DEFAULT, 500, () => {
            TOOLTIP_BROWSE_MODE = false;
            TOOLTIP_BROWSE_ID = 0;
            return GLib.SOURCE_REMOVE;
        });

        if (this._hoverTimeoutId) {
            GLib.source_remove(this._hoverTimeoutId);
            this._hoverTimeoutId = 0;
        }

        this._showing = false;
    }

    _onHover() {
        if (this.parent.hover) {
            if (!this._hoverTimeoutId) {
                if (this._showing) {
                    this._show();
                } else {
                    this._hoverTimeoutId = GLib.timeout_add(
                        GLib.PRIORITY_DEFAULT,
                        TOOLTIP_BROWSE_MODE ? 60 : 500,
                        () => {
                            this._hoverTimeoutId = 0;
                            if (this.parent?.hover)
                                this._show();
                            return GLib.SOURCE_REMOVE;
                        },
                    );
                }
            }
        } else {
            this._hide();
        }
    }

    destroy() {
        if (this._destroyId && this.parent) {
            this.parent.disconnect(this._destroyId);
            this._destroyId = 0;
        }
        if (this._hoverId && this.parent) {
            this.parent.disconnect(this._hoverId);
            this._hoverId = 0;
        }
        if (!HAS_CLUTTER_CONTROLLERS && this._buttonPressEventId && this.parent) {
            this.parent.disconnect(this._buttonPressEventId);
            this._buttonPressEventId = 0;
        }

        if (this._hoverTimeoutId) {
            GLib.source_remove(this._hoverTimeoutId);
            this._hoverTimeoutId = 0;
        }

        if (TOOLTIP_BROWSE_ID) {
            GLib.source_remove(TOOLTIP_BROWSE_ID);
            TOOLTIP_BROWSE_ID = 0;
        }
        TOOLTIP_BROWSE_MODE = false;

        if (this._bin) {
            const bin = this._bin;
            this._bin = null;
            bin.remove_all_transitions();
            if (bin.get_parent())
                Main.layoutManager.removeChrome(bin);
            if (this.custom && bin.get_child() === this.custom)
                bin.remove_child(this.custom);
            bin.destroy();
        }

        if (this._custom) {
            this._custom.destroy();
            this._custom = null;
        }
    }
}
