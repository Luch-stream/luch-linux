// Luch for the Plasma panel: the icon sits in the system tray; a click opens a popup with the receivers on the
// network and what to show on each. It talks to luchd over D-Bus (dev.luch.Luch1, docs/dbus.md), as the GNOME extension
// does; contents/code/luchctl.sh is only for when there is no luchd: whether Luch is installed, starting its service,
// or installing it. The D-Bus calls need Plasma 6.2; luchd's signals are heard from Plasma 6.4 (Signals.qml), and on
// 6.2 and 6.3 the widget asks luchd on a timer instead.
import QtQuick
import QtQuick.Layouts
import org.kde.plasma.plasmoid
import org.kde.plasma.components as PC3
import org.kde.plasma.extras as PlasmaExtras
import org.kde.plasma.plasma5support as P5Support
import org.kde.plasma.workspace.dbus as DBus
import org.kde.kirigami as Kirigami
// Which of Luch's icons a thing is: the GNOME extension's icons.js as is (a test keeps them equal), luch-parity spec/icons.json.
import "icons.mjs" as Icons
import "plain.mjs" as Plain
// The pairing code's rules (how many digits, what goes to luchd): the GNOME extension's code.js as is (a test keeps them equal).
import "code.mjs" as Code

PlasmoidItem {
    id: root

    // The words: KDE's i18n(), the English here and the other languages in ../../translate/*.po, compiled into
    // ../locale (plasma_applet_toxblh.luch.panel). plain.mjs, shared with the GNOME menu, takes them as gettext.
    readonly property var gettext: ({ gettext: s => i18n(s), pgettext: (c, s) => i18nc(c, s) })
    readonly property string ctl: "sh '" + Qt.resolvedUrl("../code/luchctl.sh").toString().replace(/^file:\/\//, "") + "' "

    // luchd on the session bus.
    readonly property string service: "dev.luch.Luch1"
    readonly property string objectPath: "/dev/luch/Luch1"
    DBus.DBusServiceWatcher {
        id: luchd
        busType: DBus.BusType.Session
        watchedService: root.service
        onRegisteredChanged: root.refresh()
    }
    readonly property bool running: luchd.registered
    // Calls `member` of dev.luch.Luch1 (or of `iface`) with string arguments (every one the widget sends is; a plain
    // JS string is not sent under an explicit signature, hence DBus.string; the signature is the arguments' tuple, "(ss)");
    // `done` gets the reply: `isError`, `error.message` (luchd's words,
    // meant to be shown), `value`.
    function call(member, args, signature, done, iface) {
        const message = { service: service, path: objectPath, iface: iface || service, member: member,
                          arguments: (args || []).map(a => new DBus.string(a)), signature: signature ? "(" + signature + ")" : "" }
        // The reply object as Plasma 6.2 has it (asyncCall's resolve/reject came later), kept until it is answered.
        const reply = DBus.SessionBus.asyncCall(message)
        if (reply.isFinished) { if (done) done(reply); return }
        inflight.push(reply)
        reply.finished.connect(() => {
            inflight.splice(inflight.indexOf(reply), 1)
            if (done) done(reply)
        })
    }
    property var inflight: []
    function why(reply) { return reply.error ? String(reply.error.message) : "" }

    // luchd's signals, where Plasma has SignalWatcher (6.4); else `signalsLive` is false and the timers below ask.
    Loader {
        id: signals
        source: "Signals.qml"
        onLoaded: item.widget = root
    }
    readonly property bool signalsLive: signals.status === Loader.Ready

    // No luchd: luchctl.sh says whether Luch is installed at all (exit 127), to offer the install or the start.
    property bool notInstalled: false
    property bool installing: false
    function install() {
        installing = true
        exec.run(ctl + "--install", (code, out) => { installing = false; if (code !== 0) root.error = out.trim(); refresh() })
    }
    function startDaemon() { exec.run(ctl + "--start", () => refresh()) }

    property var receivers: []
    property string error: ""
    readonly property var mirroringNow: receivers.filter(r => r.mirroring)

    toolTipMainText: i18n("Luch")
    toolTipSubText: mirroringNow.length > 0
        ? i18n("Showing on %1", mirroringNow[0].name)
        : i18n("Show the screen on a TV or phone")

    P5Support.DataSource {
        id: exec
        engine: "executable"
        connectedSources: []
        property var handlers: ({})
        onNewData: (source, data) => {
            const cb = handlers[source]
            delete handlers[source]
            disconnectSource(source)
            if (cb) cb(data["exit code"], (data["stdout"] || "") + (data["stderr"] || ""))
        }
        function run(cmd, cb) { handlers[cmd] = cb; connectSource(cmd) }
    }

    function refresh() {
        if (!running) {
            // luchd went away: nothing it asked for waits any more.
            receivers = []
            updateState = ({})
            pairing = null
            pending = null
            exec.run(ctl + "--check", code => {
                if (running) return
                notInstalled = code === 127
                error = notInstalled ? "" : i18n("Luch's service is not running on this computer.")
            })
            return
        }
        notInstalled = false
        // Receivers() → a(sssssqbb): id, name, model, address, interface, port, connected, mirroring.
        call("Receivers", [], "", reply => {
            if (reply.isError) { error = why(reply); receivers = []; return }
            error = ""
            receivers = (reply.value || []).map(r => ({ id: String(r[0]), name: String(r[1]), mirroring: r[7] === true }))
        })
        // What this computer can show (best first): "fast" only where luch-kms is there with its permission.
        call("Sources", [], "", reply => {
            if (!reply.isError) screenMode = (reply.value || []).map(String).indexOf("fast") >= 0 ? "fast" : "monitor"
        })
        // The ways to each TV, for "Connect with".
        call("Devices", [], "", reply => {
            if (reply.isError) return
            try { devices = JSON.parse(String(reply.value)) } catch (e) { devices = [] }
        })
        readUpdate()
    }
    property string screenMode: "fast"
    property var devices: []

    // The way a TV's screen goes by: Automatic (luchd's choice), or one picked by hand and kept for that TV.
    readonly property var wayNames: ({ luch: "Luch", cast: "Google Cast", airplay: "AirPlay", miracast: "Miracast", dlna: "DLNA" })
    readonly property var pickedWays: {
        try { return JSON.parse(Plasmoid.configuration.ways || "{}") } catch (e) { return ({}) }
    }
    function mirrorWays(id) {
        const d = devices.find(x => x.id === id || (x.transports || []).some(t => t.id === id))
        const kinds = []
        return (d ? d.transports || [] : []).filter(t => {
            const ok = (t.can || []).indexOf("mirror") >= 0 && wayNames[t.kind] !== undefined && kinds.indexOf(t.kind) < 0
            if (ok) kinds.push(t.kind)
            return ok
        })
    }
    function pickWay(id, kind) {
        const all = Object.assign({}, pickedWays)
        if (kind) all[id] = kind
        else delete all[id]
        Plasmoid.configuration.ways = JSON.stringify(all)
    }
    // The id Mirror takes for receiver `id`: the picked way's own, when the TV still has it.
    function wayId(id) {
        const way = mirrorWays(id).find(t => t.kind === pickedWays[id])
        return way ? "way:" + way.id : id
    }

    // luchd's Update property (JSON): `available`, `latest`, `can_install`, `state`, `percent`...
    property var updateState: ({})
    function readUpdate() {
        call("Get", [service, "Update"], "ss", reply => {
            if (reply.isError) { updateState = ({}); return }
            try { updateState = JSON.parse(String(reply.value)) } catch (e) { updateState = ({}) }
        }, "org.freedesktop.DBus.Properties")
    }
    readonly property bool updating: ["checking", "downloading", "installing", "waiting", "restarting"].indexOf(updateState.state) >= 0
    readonly property string update: updating
        ? i18n("Updating Luch…") + (updateState.percent > 0 ? " " + Math.round(updateState.percent) + "%" : "")
        : updateState.available === true
        ? i18n("Luch %1 is out", updateState.latest)
          + (updateState.can_install === true ? "" : ": luchctl update")
        : ""
    function installUpdate() { call("InstallUpdate", [], "", reply => { if (reply.isError) { notice = why(reply); noticeTimer.restart() } readUpdate() }) }

    // Another device's screen, asked for to be shown here: the question is open, the devices luchd found (null while it
    // looks), and where the last request stands, in luchd's words.
    property bool asking: false
    property var sources: null
    property var askState: null
    readonly property bool askWaiting: askState !== null && ["connecting", "asking", "yes"].indexOf(askState.state) >= 0
    function openAsk() {
        asking = true
        sources = null
        if (!askWaiting) askState = null
        call("ScreenSources", [], "", reply => {
            let rows = []
            try { rows = JSON.parse(String(reply.value)) } catch (e) {}
            sources = rows
            if (reply.isError) askState = { id: "", state: "failed", text: why(reply) }
        })
    }
    function askFor(id) {
        call("RequestScreen", [id], "s", reply => { if (reply.isError) askState = { id: id, state: "failed", text: why(reply) } })
    }
    function screenRequestChanged(id, json) {
        try { askState = Object.assign(JSON.parse(json), { id: id }) } catch (e) { return }
        if (askState.state === "started") asking = false
    }

    // A show is already running somewhere else: ask before starting another (stop it, or show to both).
    property var pending: null
    function begin(id, what) {
        const others = receivers.filter(r => r.mirroring && r.id !== id)
        if (what === "stop" || others.length === 0) { act(id, what); return }
        pending = { id: id, what: what, others: others }
    }
    function confirmPending(stopOthers) {
        const p = pending
        pending = null
        if (!p) return
        if (stopOthers) p.others.forEach(o => act(o.id, "stop"))
        act(p.id, p.what)
    }
    function act(id, what) {
        // Another mode on a receiver that is showing already (a window, then the whole screen or a second one): luchd
        // shows one thing per receiver, so the running show stops first.
        if (what !== "stop" && receivers.some(r => r.id === id && r.mirroring)) {
            call("StopMirror", [id], "s", () => start(id, what))
            return
        }
        start(id, what)
    }
    // A stop takes a moment to end the show: a start right after it is refused ("already mirroring") and tried again.
    Timer { id: retry; interval: 700; property var job: null; onTriggered: if (job) job() }
    function start(id, what, tries) {
        tries = tries || 0
        if (what === "stop") {
            // Mirroring, or else whatever was cast.
            call("StopMirror", [id], "s", reply => {
                if (reply.isError) call("StopCast", [id], "s", () => refresh())
                else refresh()
            })
            return
        }
        // Mirror returns once the session is set up; a failure after that comes as MirrorFailed.
        lastAsked[id] = what
        call("Mirror", [wayId(id), what], "ss", reply => {
            if (!reply.isError) { refresh(); return }
            tell(id, what, why(reply), tries)
            refresh()
        })
    }
    // What each receiver was last asked to show: a failure that comes later (MirrorFailed), and the show after a code,
    // go on with that.
    property var lastAsked: ({})
    // Why a show did not start, from Mirror's refusal or MirrorFailed.
    function tell(id, what, why, tries) {
        if (why.indexOf("already mirroring") >= 0 && tries < 6) {
            retry.job = () => start(id, what, tries + 1)
            retry.restart()
            return
        }
        // The first show to a receiver: it shows a code (a Luch receiver's six digits, an AirPlay TV's as many as it
        // makes, 4 on an Apple TV or an LG), or an AirPlay device asks its password; typed into the question below.
        // The code may be a Miracast sink's under the TV's row: its own id is in the refusal.
        if (Code.asksForPairing(why)) {
            askPairing(Code.pairingId(why) || id, id, what)
            return
        }
        // Why it did not start, in luchd's words (the TV ignores this computer after wrong codes, it went away...): an
        // AirPlay pairing step's in its own words, the rest in plain words in the widget's language where the
        // GNOME menu has them (plain.mjs, a copy of plain.js), else as luchd said it.
        notice = stepWords(why) || Plain.plainProblem(why, gettext) || ""
        noticeTimer.restart()
    }
    function mirrorFailed(id, reason) {
        const row = receivers.find(r => r.id === id || mirrorWays(r.id).some(t => t.id === id))
        const to = row ? row.id : id
        tell(to, lastAsked[to] || screenMode, reason, 6)
        refresh()
    }

    // Pairing asked by a receiver: {id (whose code it is), show (the receiver to show to), what, name, err, state
    // (luchd's Pairing JSON)}. A wrong code ends that pairing; showing again brings a new code.
    property var pairing: null
    function askPairing(id, show, what) {
        // Asked while the popup is closed (the TV shows its code some seconds after the click): it opens by itself.
        expanded = true
        call("Pairing", [id], "s", reply => {
            const state = parseState(reply)
            const r = receivers.find(x => x.id === show)
            pairing = { id: id, show: show, what: what, name: state.name || (r ? r.name : id),
                        err: pairing && pairing.id === id ? pairing.err : "", state: state }
        })
    }
    function parseState(reply) {
        if (reply.isError) return ({ step: "none" })
        try { return JSON.parse(String(reply.value)) } catch (e) { return ({ step: "none" }) }
    }
    // PairChanged, or the timer below while the question is open: the TV allowed the connection (a code now), the
    // backoff counts down, or luchd let the code go.
    function pairChanged(id, json) {
        if (!pairing || pairing.id !== id) return
        let state
        try { state = JSON.parse(json) } catch (e) { return }
        if (state.step === "none" && !pairBusy && Code.askedFor(pairing.state) !== null) {
            // luchd let an AirPlay TV's code go (asked for too long): what is typed would reach nothing.
            pairing = null
            return
        }
        if (state.step === "paired" || state.step === "failed") return
        pairing = Object.assign({}, pairing, { state: state })
    }
    Timer {
        interval: 1000; repeat: true; running: root.pairing !== null && !root.pairBusy
        onTriggered: { const id = root.pairing.id; root.call("Pairing", [id], "s", reply => { if (!reply.isError) root.pairChanged(id, String(reply.value)) }) }
    }
    readonly property var codeWords: ({
        codeDigits: n => i18n("%1 digits", String(n)),
        codeFromTv: i18n("Code from the TV")
    })
    // What the question takes: "code", "password" (an AirPlay device's), or null while the TV still asks its person.
    readonly property var asked: pairing ? Code.askedFor(pairing.state) : null
    readonly property var codeRule: Code.codeRule(pairing ? pairing.state : null, codeWords)
    readonly property int codeWait: pairing ? Code.codeWait(pairing.state) : 0
    function codeOk(text) {
        if (asked === "password") return Code.cleanPassword(text) !== null
        return asked === "code" && Code.cleanCode(text, codeRule) !== null
    }
    property string notice: ""
    Timer { id: noticeTimer; interval: 15000; onTriggered: root.notice = "" }
    // Given up: an AirPlay TV's code waits in luchd, which sends the TV nothing meanwhile; CancelPair lets it go and
    // stops nothing else.
    function cancelPairing() {
        const p = pairing
        pairing = null
        if (!p) return
        if (p.id.indexOf("airplay:") === 0 && Code.askedFor(p.state) === "code") call("CancelPair", [p.id], "s")
        // The TV still shows its code for a while: "Enter code" asks again.
        else { waitingCode = p; waitingTimer.restart() }
    }
    property var waitingCode: null
    Timer { id: waitingTimer; interval: 120000; onTriggered: root.waitingCode = null }
    function enterCode() {
        const p = waitingCode
        waitingCode = null
        if (!p) return
        call("Pairing", [p.id], "s", reply => {
            // luchd let it go meanwhile: the show again, for a new code.
            if (parseState(reply).step === "none") act(p.show, p.what)
            else askPairing(p.id, p.show, p.what)
        })
    }
    // The step of HomeKit's pair-setup or pair-verify an AirPlay TV's pairing failed at, as luchd's words name it
    // ("(M6)", "(pin-start)"), or "".
    function pairStep(why) {
        // The last one named: luchd puts it after its words, a TV's own name comes first.
        const all = why.match(/\((pin-start|M[246]|V[24])\)/g)
        return all ? all[all.length - 1].slice(1, -1) : ""
    }
    // That failure in words, the step in them; "" for a wrong code, the lockout or any other failure.
    function stepWords(why) {
        const s = pairStep(why)
        const w = s === "pin-start" && why.indexOf("did not show a code") >= 0 ? i18n("The TV did not show a code (%1). Try again.", s)
            : !s ? null
            : why.indexOf("busy pairing with another device") >= 0 ? i18n("The TV is connecting another device now (%1). Wait a moment and try again.", s)
            : why.indexOf("does not pair now") >= 0 ? i18n("The TV does not take new connections now (%1). Try again later.", s)
            : why.indexOf("did not start the pairing") >= 0 ? i18n("The TV did not start connecting (%1). Try again.", s)
            : why.indexOf("could not prove it knows the code") >= 0 ? i18n("The TV did not confirm the code (%1). Try again: it will show a new code.", s)
            : why.indexOf("did not confirm itself at the last step") >= 0 ? i18n("The TV did not confirm itself at the last step (%1). Try again: it will show a new code.", s)
            : why.indexOf("no longer knows this") >= 0 && s[0] === "V" ? i18n("The TV no longer recognises this computer (%1). Connect again: it will show a new code.", s)
            : null
        return w || ""
    }
    property bool pairBusy: false
    function pair(text) {
        const p = pairing
        const password = asked === "password"
        const code = password ? Code.cleanPassword(text) : Code.cleanCode(text, codeRule)
        if (code === null) return
        pairBusy = true
        call("Pair", [p.id, code], "ss", reply => {
            pairBusy = false
            if (!reply.isError) { pairing = null; act(p.show, p.what); return }
            // Locked out after wrong codes, or the code no longer waits: luchd's words (how long to wait), and no new
            // show asked for now (luchd would send the TV nothing anyway). A wrong code: the show again, for a new code.
            const why = root.why(reply)
            // A TV in HomeKit's backoff keeps its code ("refuses tries for N s: then type the code on its screen
            // again"): the same code is typed again, no new show.
            const wait = why.indexOf("try again in") >= 0 || why.indexOf("no longer shows") >= 0
                || why.indexOf("type the code on its screen again") >= 0
            // An AirPlay TV's pairing that failed at another step than the code: that step in words (luchd's "(M6)").
            const step = pairStep(why)
            const at = step ? " (" + step + ")" : ""
            // Only a wrong code is "the code did not fit"; another step's failure without words of its own is luchd's.
            const wrong = why.indexOf("code or password is wrong") >= 0 || why.indexOf("wrong code") >= 0 || !step
            // What the person can do something about stays in luchd's words (what to allow, its paired devices).
            const own = password || ["Anyone on the Same Network", "lets only the people of its Apple Home", "asks for a code first",
                         "does not take the fixed code", "cannot take more paired devices", "busy playing for another device"]
                .some(w => why.indexOf(w) >= 0)
            pairing = Object.assign({}, p, {
                err: wait || own ? why : stepWords(why) || (!wrong ? why : null) || (step ? i18n("The code did not fit (%1). The TV shows a new one: type that.", step) : i18n("The code did not fit. The TV shows a new one: type that.")) })
            if (!wait && !password) act(p.show, p.what)
        })
    }

    // With luchd's signals the list follows ReceiversChanged, and is asked again only now and then; without them it is
    // asked often while the popup is open, seldom while it is closed.
    Timer { interval: root.signalsLive ? 15000 : 4000; repeat: true; running: root.expanded; triggeredOnStart: true; onTriggered: root.refresh() }
    // The popup opened: luchd looks for TVs anew (it does so by itself only while a list is open).
    onExpandedChanged: if (expanded && running) call("Refresh", [], "")
    Timer { interval: root.signalsLive ? 120000 : 30000; repeat: true; running: !root.expanded; triggeredOnStart: true; onTriggered: root.refresh() }

    compactRepresentation: MouseArea {
        onClicked: root.expanded = !root.expanded
        hoverEnabled: true
        Kirigami.Icon {
            anchors.centerIn: parent
            width: Kirigami.Units.iconSizes.smallMedium     // the size of the other panel icons
            height: width
            // Luch's tray mark, as every platform has it, with the sign of what is going on.
            source: root.iconUrl(Icons.tray({showing: root.mirroringNow.length > 0, busy: root.pending !== null || root.pairBusy,
                                             attention: root.pairing !== null}))
            isMask: true
            color: Kirigami.Theme.textColor
            active: parent.containsMouse
        }
    }

    function iconUrl(id) {
        return Qt.resolvedUrl("icons/" + Icons.fileOf(id))
    }

    // A receiver's icon: showing now, else its kind by its name.
    function rowIcon(r) {
        return iconUrl(r.mirroring ? Icons.rowIcon({showing: true}) : Icons.kind({name: r.name}, "receiver"))
    }

    fullRepresentation: PlasmaExtras.Representation {
        implicitWidth: Kirigami.Units.gridUnit * 24
        // As tall as the list, or as what covers it (a question, the empty list's message), whichever is taller.
        implicitHeight: Math.max(Kirigami.Units.gridUnit * 13, Math.min(Kirigami.Units.gridUnit * 30, Math.max(
            header.height + list.contentHeight,
            root.pending !== null ? askBox.implicitHeight : 0,
            root.pairing !== null ? pairBox.implicitHeight : 0,
            root.asking ? sourcesBox.implicitHeight : 0,
            list.count === 0 ? header.height + emptyBox.implicitHeight : 0) + Kirigami.Units.gridUnit * 2))
        collapseMarginsHint: true

        header: PlasmaExtras.PlasmoidHeading {
            id: header
            contentItem: RowLayout {
                spacing: Kirigami.Units.largeSpacing
                Kirigami.Icon { source: Qt.resolvedUrl("luch.svg"); implicitWidth: Kirigami.Units.iconSizes.medium; implicitHeight: implicitWidth }
                ColumnLayout {
                    spacing: 0
                    Kirigami.Heading { level: 3; text: i18n("Luch"); Layout.fillWidth: true }
                    PC3.Label {
                        text: root.notice !== "" ? root.notice
                            : root.mirroringNow.length > 0 ? i18n("Showing on %1", root.mirroringNow[0].name)
                            : root.update !== "" ? root.update
                                                 : i18n("Where to show the screen")
                        color: root.notice !== "" ? Kirigami.Theme.negativeTextColor : Kirigami.Theme.textColor
                        opacity: root.notice !== "" ? 1 : 0.7
                        Layout.fillWidth: true
                        wrapMode: root.notice !== "" ? Text.Wrap : Text.NoWrap
                        elide: Text.ElideRight
                    }
                }
                // Only where luchd's signals come (Plasma 6.4): the answer is one.
                PC3.ToolButton {
                    visible: root.running && root.signalsLive
                    icon.name: "video-display"
                    display: PC3.AbstractButton.IconOnly
                    text: i18n("Ask for the screen")
                    PC3.ToolTip { text: parent.text }
                    onClicked: root.openAsk()
                }
                // A new release luchd can put in by itself (install.sh's copy, the Flatpak): one click.
                PC3.ToolButton {
                    visible: root.notice === "" && root.mirroringNow.length === 0 && !root.updating
                             && root.updateState.available === true && root.updateState.can_install === true
                    icon.name: "update-none"
                    text: i18n("Update")
                    onClicked: root.installUpdate()
                }
            }
        }

        Rectangle {   // the question: another show is running
            anchors.fill: parent
            visible: root.pending !== null
            color: Qt.alpha(Kirigami.Theme.backgroundColor, 0.94)
            z: 10
            MouseArea { anchors.fill: parent }   // swallows clicks under the question
            ColumnLayout {
                id: askBox
                anchors.centerIn: parent
                width: parent.width - Kirigami.Units.gridUnit * 3
                spacing: Kirigami.Units.largeSpacing
                Kirigami.Icon { source: "dialog-warning"; Layout.alignment: Qt.AlignHCenter; implicitWidth: Kirigami.Units.iconSizes.huge; implicitHeight: implicitWidth }
                Kirigami.Heading { level: 3; text: i18n("A show is already running"); Layout.fillWidth: true; horizontalAlignment: Text.AlignHCenter; wrapMode: Text.Wrap }
                PC3.Label {
                    Layout.fillWidth: true; horizontalAlignment: Text.AlignHCenter; wrapMode: Text.Wrap
                    text: root.pending ? i18n("Showing to %1. Stop it first, or show to both?", root.pending.others.map(o => o.name).join(", ")) : ""
                }
                PC3.Button { Layout.fillWidth: true; highlighted: true; text: i18n("Stop it and start"); icon.name: "media-playback-stop"; onClicked: root.confirmPending(true) }
                PC3.Button { Layout.fillWidth: true; text: i18n("Show to both"); onClicked: root.confirmPending(false) }
                PC3.Button { Layout.fillWidth: true; flat: true; text: i18n("Cancel"); onClicked: root.pending = null }
            }
        }

        Rectangle {   // the question: the receiver shows a pairing code
            anchors.fill: parent
            visible: root.pairing !== null
            color: Qt.alpha(Kirigami.Theme.backgroundColor, 0.96)
            z: 11
            MouseArea { anchors.fill: parent }
            ColumnLayout {
                id: pairBox
                anchors.centerIn: parent
                width: parent.width - Kirigami.Units.gridUnit * 3
                spacing: Kirigami.Units.largeSpacing
                Kirigami.Icon { source: "dialog-password"; Layout.alignment: Qt.AlignHCenter; implicitWidth: Kirigami.Units.iconSizes.huge; implicitHeight: implicitWidth }
                Kirigami.Heading {
                    level: 3; Layout.fillWidth: true; horizontalAlignment: Text.AlignHCenter; wrapMode: Text.Wrap
                    text: root.pairing ? i18n("Pair with %1", root.pairing.name) : ""
                }
                PC3.Label {
                    Layout.fillWidth: true; horizontalAlignment: Text.AlignHCenter; wrapMode: Text.Wrap
                    text: !root.pairing ? ""
                          : root.asked === null
                          ? i18n("The TV asks first: press Allow on its screen. Its code shows up after that.")
                          : root.asked === "password"
                          ? i18n("This device asks for its AirPlay password. Type it here; later shows need nothing.")
                          : root.codeWait > 0
                          ? i18n("The TV takes the code in %1 s. Type it meanwhile.", String(root.codeWait))
                          : root.codeRule.min !== 6 || root.codeRule.max !== 6
                          ? i18n("The first time, the TV shows a code. Type the code on the TV here; later shows need nothing.")
                          : i18n("The first time, the TV shows a six-digit code. Type it here; later shows need nothing.")
                }
                PC3.TextField {
                    id: codeField
                    visible: root.asked !== null
                    Layout.alignment: Qt.AlignHCenter
                    implicitWidth: Kirigami.Units.gridUnit * (root.asked === "password" ? 12 : 8)
                    horizontalAlignment: TextInput.AlignHCenter
                    font.pointSize: Kirigami.Theme.defaultFont.pointSize * (root.asked === "password" ? 1.2 : 1.6)
                    placeholderText: root.asked === "password" ? i18n("Password") : root.codeRule.hint
                    echoMode: root.asked === "password" ? TextInput.Password : TextInput.Normal
                    inputMethodHints: root.asked === "password" ? Qt.ImhSensitiveData : Qt.ImhDigitsOnly
                    validator: root.asked === "password" ? null : digitsOnly
                    RegularExpressionValidator { id: digitsOnly; regularExpression: /[0-9 -]{0,12}/ }
                    onVisibleChanged: if (visible) { text = ""; forceActiveFocus() }
                    onAccepted: if (root.codeOk(text) && root.codeWait === 0) root.pair(text)
                    // A wrong code: the field empties for the new one (only when the words change: the state is asked
                    // every second while the question is open).
                    property string shownErr: ""
                    Connections {
                        target: root
                        function onPairingChanged() {
                            const err = root.pairing ? root.pairing.err : ""
                            if (err !== codeField.shownErr && err !== "") codeField.text = ""
                            codeField.shownErr = err
                        }
                    }
                }
                PC3.Label {
                    visible: root.pairing !== null && root.pairing.err !== ""
                    Layout.fillWidth: true; horizontalAlignment: Text.AlignHCenter; wrapMode: Text.Wrap
                    color: Kirigami.Theme.negativeTextColor
                    text: root.pairing ? root.pairing.err : ""
                }
                PC3.Button {
                    Layout.fillWidth: true; highlighted: true; icon.name: "network-connect"
                    visible: root.asked !== null
                    enabled: !root.pairBusy && root.codeWait === 0 && root.codeOk(codeField.text)
                    text: root.pairBusy ? i18n("Pairing…") : i18n("Pair")
                    onClicked: root.pair(codeField.text)
                }
                PC3.Button { Layout.fillWidth: true; flat: true; text: i18n("Cancel"); onClicked: root.cancelPairing() }
            }
        }

        Rectangle {   // whose screen to ask for
            anchors.fill: parent
            visible: root.asking
            color: Qt.alpha(Kirigami.Theme.backgroundColor, 0.96)
            z: 9
            MouseArea { anchors.fill: parent }
            ColumnLayout {
                id: sourcesBox
                anchors.centerIn: parent
                width: parent.width - Kirigami.Units.gridUnit * 3
                spacing: Kirigami.Units.largeSpacing
                Kirigami.Heading { level: 3; text: i18n("Ask for the screen"); Layout.fillWidth: true; horizontalAlignment: Text.AlignHCenter; wrapMode: Text.Wrap }
                PC3.Label {
                    visible: text !== ""
                    Layout.fillWidth: true; horizontalAlignment: Text.AlignHCenter; wrapMode: Text.Wrap
                    text: root.askState !== null ? root.askState.text || ""
                        : root.sources === null ? i18n("Looking for devices…")
                        : root.sources.length === 0 ? i18n("No device to ask: open Luch on it, on this network") : ""
                }
                Repeater {
                    model: root.askWaiting ? [] : root.sources || []
                    ColumnLayout {
                        Layout.fillWidth: true
                        spacing: 0
                        PC3.Button {
                            Layout.fillWidth: true
                            enabled: modelData.paired === true
                            text: modelData.name
                            onClicked: root.askFor(modelData.id)
                        }
                        PC3.Label {
                            visible: text !== ""
                            Layout.fillWidth: true; wrapMode: Text.Wrap; opacity: 0.7
                            text: modelData.hint || ""
                        }
                    }
                }
                PC3.Button {
                    Layout.fillWidth: true; flat: true; text: i18n("Cancel")
                    onClicked: {
                        if (root.askWaiting) root.call("CancelScreenRequest", [root.askState.id], "s")
                        root.asking = false
                    }
                }
            }
        }

        contentItem: ListView {
            id: list
            model: root.receivers
            spacing: Kirigami.Units.largeSpacing
            topMargin: Kirigami.Units.largeSpacing
            bottomMargin: Kirigami.Units.largeSpacing
            leftMargin: Kirigami.Units.largeSpacing
            rightMargin: Kirigami.Units.largeSpacing
            clip: true
            delegate: Rectangle {
                width: list.width - list.leftMargin - list.rightMargin
                implicitHeight: card.implicitHeight + Kirigami.Units.largeSpacing * 2
                height: implicitHeight
                radius: Kirigami.Units.largeSpacing
                color: Qt.alpha(Kirigami.Theme.textColor, 0.06)
                border.width: modelData.mirroring ? 2 : 1
                border.color: modelData.mirroring ? "#ffb547" : Qt.alpha(Kirigami.Theme.textColor, 0.12)

                ColumnLayout {
                    id: card
                    anchors { left: parent.left; right: parent.right; top: parent.top; margins: Kirigami.Units.largeSpacing }
                    spacing: Kirigami.Units.largeSpacing

                    RowLayout {
                        spacing: Kirigami.Units.largeSpacing
                        Kirigami.Icon { source: root.rowIcon(modelData); isMask: true; color: Kirigami.Theme.textColor; implicitWidth: Kirigami.Units.iconSizes.large; implicitHeight: implicitWidth }
                        ColumnLayout {
                            spacing: 0
                            Layout.fillWidth: true
                            Kirigami.Heading { level: 4; text: modelData.name; Layout.fillWidth: true; elide: Text.ElideRight }
                            PC3.Label {
                                text: modelData.mirroring ? i18n("showing now") : i18n("ready")
                                color: modelData.mirroring ? "#ffb547" : Kirigami.Theme.positiveTextColor
                                font.bold: modelData.mirroring
                            }
                        }
                        PC3.Button {
                            visible: !modelData.mirroring
                            highlighted: true
                            text: i18n("Show screen")
                            icon.name: "media-playback-start"
                            onClicked: root.begin(modelData.id, root.screenMode)
                        }
                        PC3.Button {
                            visible: modelData.mirroring
                            text: i18n("Stop")
                            icon.name: "media-playback-stop"
                            onClicked: root.act(modelData.id, "stop")
                        }
                    }

                    Flow {
                        Layout.fillWidth: true
                        spacing: Kirigami.Units.smallSpacing
                        PC3.Button {
                            visible: root.waitingCode !== null && root.waitingCode.show === modelData.id && !modelData.mirroring
                            text: i18n("Enter code"); icon.name: "dialog-password"
                            onClicked: root.enterCode()
                        }
                        PC3.Button { flat: true; text: i18n("Pick a screen"); icon.name: "monitor"; onClicked: root.begin(modelData.id, "monitor") }
                        PC3.Button { flat: true; text: i18n("One window"); icon.name: "window"; onClicked: root.begin(modelData.id, "window") }
                        PC3.Button { flat: true; text: i18n("Second screen"); icon.name: "video-display-add"; onClicked: root.begin(modelData.id, "virtual") }
                    }

                    // The TV's ways, when it has more than one that shows the screen: a way that works badly on this
                    // TV is passed over by hand.
                    RowLayout {
                        id: wayRow
                        readonly property var ways: root.mirrorWays(modelData.id)
                        visible: ways.length > 1 && !modelData.mirroring
                        spacing: Kirigami.Units.smallSpacing
                        PC3.Label { text: i18n("Connect with") }
                        PC3.ComboBox {
                            implicitWidth: Kirigami.Units.gridUnit * 10
                            model: [i18n("Automatic")].concat(wayRow.ways.map(t => root.wayNames[t.kind]))
                            currentIndex: wayRow.ways.findIndex(t => t.kind === root.pickedWays[modelData.id]) + 1
                            onActivated: index => root.pickWay(modelData.id, index > 0 ? wayRow.ways[index - 1].kind : "")
                        }
                    }
                }
            }

            PlasmaExtras.PlaceholderMessage {
                id: emptyBox
                anchors.centerIn: parent
                width: parent.width - Kirigami.Units.gridUnit * 2
                visible: list.count === 0
                iconName: root.notInstalled ? "download" : root.error !== "" ? "dialog-error" : "network-wireless"
                text: root.notInstalled ? i18n("Luch is not installed")
                    : root.error !== "" ? i18n("Luch is not running")
                                        : i18n("No receivers found")
                explanation: root.notInstalled
                    ? i18n("The widget needs Luch on this computer. The install opens in a terminal and asks for the password once.")
                    : root.error !== "" ? root.error
                    : i18n("Open the Luch app on the TV, projector or phone in the same network.")
                helpfulAction: root.notInstalled
                    ? installAction
                    : root.error !== "" ? startAction : null
                Kirigami.Action {
                    id: installAction
                    icon.name: "download"
                    enabled: !root.installing
                    text: root.installing ? i18n("Installing…") : i18n("Install Luch")
                    onTriggered: root.install()
                }
                Kirigami.Action {
                    id: startAction
                    icon.name: "media-playback-start"
                    text: i18n("Start Luch")
                    onTriggered: root.startDaemon()
                }
            }
        }
    }
}
