import QtQuick
import qs.island

// Next to the island when a reboot is needed, or when more updates wait than
// `bubble_from`. A click opens the page.
Item {
    id: root

    property var payload: ({})
    readonly property var reboot: payload.reboot ?? []
    readonly property int count: payload.count ?? 0
    // What the pointer resting on it shows beside it.
    readonly property string tooltip: {
        const updates = count === 1 ? "1 update" : `${count} updates`;
        if (reboot.length === 0)
            return updates;
        return count > 0 ? `Reboot needed · ${updates}` : "Reboot needed";
    }

    implicitWidth: 26
    implicitHeight: 26

    Symbol {
        anchors.centerIn: parent
        name: root.reboot.length > 0 ? "reboot" : "deployed_code_update"
        size: 16
        color: root.reboot.length > 0 ? Theme.danger : Theme.foreground
    }
}
