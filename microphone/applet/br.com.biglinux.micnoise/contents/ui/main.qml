/* SPDX-License-Identifier: GPL-3.0-or-later */
import QtQuick
import QtQuick.Layouts
import org.kde.plasma.plasmoid
import org.kde.plasma.core as PlasmaCore
import org.kde.plasma.components as PlasmaComponents
import org.kde.kirigami as Kirigami
import org.kde.plasma.plasma5support as Plasma5Support

PlasmoidItem {
    id: root
    property bool micEnabled: false
    property bool outputEnabled: false
    // The plugin whose mark keeps a microphone filter out, "" without one.
    property string micFault: ""
    property bool outputReady: false
    property bool bigsoundInstalled: false
    property bool audioAvailable: false
    property bool busy: false
    property string actionError: ""
    property string statusError: ""
    property bool watcherDisabled: false
    property int watcherBackoff: 1000
    // A status read asked for while one runs: that one may predate the change.
    property bool statusAgain: false
    readonly property bool anyEnabled: micEnabled || outputEnabled
    readonly property bool needsAttention: !audioAvailable || micFault.length > 0 || (outputEnabled && !outputReady)
    readonly property string statusCommand: "/usr/bin/biglinux-microphone-cli status"
    // kstart returns once the window started, so the source ends and the
    // next Open settings… runs again, raising the window already open.
    readonly property string openConfigCommand: "kstart -- /usr/bin/bigsound-app --input"
    // The status is read when the applet loads, when settings.json changes,
    // when an action finishes and when the popup opens; nothing polls.
    // Watch the directory for settings.json alone: it is replaced through a
    // temporary file beside it, and the lock is touched on every save, so an
    // event on either would end the watch before the rename. Missing
    // optional tools stop this lane; other failures back off instead of
    // spawning every 100 ms.
    readonly property string watchCommand: "sh -c 'command -v inotifywait >/dev/null 2>&1 || exit 78; d=\"${XDG_CONFIG_HOME:-$HOME/.config}/biglinux-microphone\"; test -d \"$d\" || exit 75; exec inotifywait -q --include \"/settings[.]json$\" -e close_write,moved_to,delete --format=%f \"$d\" 2>/dev/null'"

    Plasmoid.status: anyEnabled ? PlasmaCore.Types.ActiveStatus : PlasmaCore.Types.PassiveStatus
    Plasmoid.icon: needsAttention ? "dialog-warning-symbolic" : (anyEnabled ? "big-noise-reduction-on" : "big-noise-reduction-off")

    function refreshStatus() {
        if (executable.connectedSources.indexOf(statusCommand) !== -1) statusAgain = true
        else executable.exec(statusCommand)
    }
    function change(key, enabled) {
        if (busy) return
        busy = true
        actionError = ""
        executable.exec("/usr/bin/biglinux-microphone-cli set " + key + (enabled ? " on" : " off"))
    }
    function openConfigurator() { executable.exec(openConfigCommand) }
    // What a `set` that ended with `code` did: 16 saved the change, which
    // the microphones do not follow yet.
    function failedAction(code) {
        if (code === 16) return i18nd("biglinux-microphone", "The change is saved, but the microphones do not follow it yet.")
        return i18nd("biglinux-microphone", "The change could not be applied. Your previous choices have been kept where possible. Open settings for details.")
    }
    function startSettingsWatch() {
        if (!watcherDisabled && watcher.connectedSources.length === 0) watcher.connectSource(watchCommand)
    }
    function parseStatus(stdout) {
        try {
            const data = JSON.parse(stdout)
            if (typeof data.mic_enabled !== "boolean" || typeof data.output_enabled !== "boolean") throw new Error("invalid status schema")
            micEnabled = data.mic_enabled
            outputEnabled = data.output_enabled
            audioAvailable = data.audio_available === true
            micFault = typeof data.mic_fault === "string" ? data.mic_fault : ""
            outputReady = data.output_running === true
            bigsoundInstalled = data.bigsound_installed === true
            statusError = ""
        } catch (error) {
            audioAvailable = false
            statusError = i18nd("biglinux-microphone", "Could not read the microphone status. Open settings for details.")
        }
    }

    Plasma5Support.DataSource {
        id: executable
        engine: "executable"
        connectedSources: []
        function exec(command) {
            if (connectedSources.indexOf(command) === -1) connectSource(command)
        }
        onNewData: function(sourceName, data) {
            disconnectSource(sourceName)
            if (sourceName === root.statusCommand) {
                if (data["exit code"] === 0) root.parseStatus(data["stdout"])
                else {
                    root.audioAvailable = false
                    root.statusError = i18nd("biglinux-microphone", "Could not read the microphone status. Open settings for details.")
                }
                if (root.statusAgain) {
                    root.statusAgain = false
                    exec(root.statusCommand)
                }
            } else if (sourceName !== root.openConfigCommand) {
                root.busy = false
                if (data["exit code"] !== 0) root.actionError = root.failedAction(data["exit code"])
                root.refreshStatus()
            }
        }
    }
    Plasma5Support.DataSource {
        id: watcher
        engine: "executable"
        connectedSources: []
        onNewData: function(sourceName, data) {
            disconnectSource(sourceName)
            const code = data["exit code"]
            if (code === 78) { root.watcherDisabled = true; return }
            if (code === 0) {
                root.watcherBackoff = 1000
                if (String(data["stdout"]).trim() === "settings.json") root.refreshStatus()
                respawn.interval = 250
            } else {
                respawn.interval = root.watcherBackoff
                root.watcherBackoff = Math.min(root.watcherBackoff * 2, 60000)
            }
            respawn.restart()
        }
    }
    // A save while the watch was away raises no event: read the status again.
    Timer { id: respawn; repeat: false; onTriggered: { root.startSettingsWatch(); root.refreshStatus() } }
    Component.onCompleted: { refreshStatus(); startSettingsWatch() }
    onExpandedChanged: if (expanded) refreshStatus()

    compactRepresentation: PlasmaComponents.ToolButton {
        icon.name: Plasmoid.icon
        Accessible.name: i18nd("biglinux-microphone", "Microphone filter")
        Accessible.description: root.needsAttention ? i18nd("biglinux-microphone", "Audio needs attention. Open the controls for details.") : i18nd("biglinux-microphone", "Open audio filter controls")
        onClicked: root.expanded = !root.expanded
        TapHandler { acceptedButtons: Qt.MiddleButton; onTapped: root.openConfigurator() }
    }
    fullRepresentation: ColumnLayout {
        Layout.preferredWidth: Kirigami.Units.gridUnit * 20
        Layout.minimumWidth: Kirigami.Units.gridUnit * 14
        spacing: Kirigami.Units.smallSpacing
        PlasmaComponents.Label {
            text: i18nd("biglinux-microphone", "Filter noise")
            font.bold: true
            Layout.fillWidth: true
            wrapMode: Text.WordWrap
        }
        PlasmaComponents.Label {
            visible: root.actionError.length > 0 || root.statusError.length > 0 || root.needsAttention
            text: root.actionError.length > 0 ? root.actionError : root.statusError.length > 0 ? root.statusError : i18nd("biglinux-microphone", "Some audio filters are not ready. Open settings to check them.")
            Layout.fillWidth: true
            wrapMode: Text.WordWrap
            Accessible.name: text
        }
        PlasmaComponents.Switch {
            id: micSwitch
            text: i18nd("biglinux-microphone", "Microphone filter")
            Accessible.name: text
            Accessible.description: i18nd("biglinux-microphone", "Turning this off pauses the effects without erasing your preferences.")
            checked: root.micEnabled
            enabled: !root.busy && root.audioAvailable
            Layout.fillWidth: true
            onToggled: root.change("mic", checked)
            // The toggle sets `checked` itself, ending its binding: once the
            // action ends, the switch follows the status again, a refused
            // change included.
            Connections {
                target: root
                function onBusyChanged() {
                    if (!root.busy) micSwitch.checked = Qt.binding(function() { return root.micEnabled })
                }
            }
        }
        PlasmaComponents.Label {
            text: i18nd("biglinux-microphone", "Cleans your voice for calls and recordings")
            Layout.fillWidth: true
            wrapMode: Text.WordWrap
        }
        PlasmaComponents.Label {
            text: i18nd("biglinux-microphone", "Sound you hear")
            Layout.fillWidth: true
            wrapMode: Text.WordWrap
        }
        PlasmaComponents.Label {
            text: root.bigsoundInstalled
                ? i18nd("biglinux-microphone", "Choose the programs and browser tabs to clean in BigSound.")
                : i18nd("biglinux-microphone", "Install BigSound to choose the programs and browser tabs to clean.")
            Layout.fillWidth: true
            wrapMode: Text.WordWrap
            opacity: 0.7
        }
        PlasmaComponents.BusyIndicator { visible: root.busy; running: root.busy; Layout.alignment: Qt.AlignHCenter }
        PlasmaComponents.Button {
            text: i18nd("biglinux-microphone", "Open settings…")
            icon.name: "preferences-desktop-sound"
            Layout.alignment: Qt.AlignTrailing
            onClicked: { root.openConfigurator(); root.expanded = false }
        }
    }
}
