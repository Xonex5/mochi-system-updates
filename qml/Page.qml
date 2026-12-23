pragma ComponentBehavior: Bound

import QtQuick
import qs.island
import "Rows.js" as Rows

// The control center page: what the system needs, then every package waiting,
// grouped by source, the kernel, the graphics driver and Mochi's own first.
// Refresh looks again; Update opens a terminal with the system's own upgrade.
Item {
    id: root

    property var payload: null
    readonly property int count: payload?.count ?? 0
    readonly property bool checking: payload?.checking ?? false
    readonly property var checkedAt: payload?.checked_at ?? null
    readonly property var reboot: payload?.reboot ?? []
    // What went wrong, the Update button's failure first.
    readonly property var problems: (payload?.launch_error ? [payload.launch_error] : []).concat(payload?.errors ?? [])
    readonly property var titles: ({
            "rebuild": "Need a rebuild",
            "repos": "Repositories",
            "aur": "AUR",
            "flatpak": "Flatpak · updated by flatpak update",
            "held": "Held back by IgnorePkg, not counted"
        })
    readonly property var marks: ({
            "kernel": "Kernel",
            "graphics": "Graphics",
            "mochi": "Mochi"
        })
    // How many rows each group has, and with them the groups there are.
    property var groups: ({})
    readonly property int headingHeight: Theme.controlHeight
    readonly property int rowHeight: Theme.controlHeight
    // Rows and headings have one height each, so the list's is known without
    // building them all.
    readonly property real wanted: rows.count * rowHeight + Object.keys(groups).length * headingHeight
    // The page fits the control center, and the list scrolls inside it.
    readonly property real room: Math.max(rowHeight * 5, 440 - head.height)
    property real now: Date.now() / 1000

    implicitWidth: 560
    implicitHeight: head.height + Theme.spaceMedium + (rows.count === 0 ? 72 : Math.min(wanted, room))

    // Which rows the model has. The state changes when a check starts and
    // ends too, with the same list.
    property string list: ""

    function follow(): void {
        root.now = Date.now() / 1000;
        const list = root.payload?.list ?? "";
        if (list === root.list)
            return;
        root.list = list;
        const next = root.payload?.rows ?? [];
        const groups = {};
        for (const row of next)
            groups[row.group] = (groups[row.group] ?? 0) + 1;
        root.groups = groups;
        Rows.sync(rows, next);
    }

    onPayloadChanged: follow()
    Component.onCompleted: follow()

    Timer {
        interval: 60000
        repeat: true
        running: root.visible
        onTriggered: root.now = Date.now() / 1000
    }

    ListModel {
        id: rows
    }

    Column {
        id: head

        width: parent.width
        spacing: Theme.spaceSmall

        PanelHeader {
            width: parent.width
            title: {
                if (root.checkedAt === null)
                    return root.checking ? "Looking for updates…" : "Not checked yet";
                if (root.count === 0)
                    return "Up to date";
                return root.count === 1 ? "1 update" : `${root.count} updates`;
            }

            Text {
                anchors.verticalCenter: parent.verticalCenter
                rightPadding: Theme.spaceSmall
                visible: text !== ""
                text: root.checkedAt === null ? "" : `Checked ${Rows.ago(root.checkedAt, root.now)}`
                color: Theme.muted
                font.pixelSize: Theme.textCaption
                font.family: Theme.fontFamily
            }

            ActionButton {
                enabled: !root.checking
                text: root.checking ? "Checking…" : "Refresh"
                icon: "refresh"
                tone: "ghost"
                onClicked: Daemon.command("system-updates", "refresh", [])
            }

            ActionButton {
                text: "Update"
                icon: "terminal"
                tone: root.count > 0 ? "accent" : "neutral"
                onClicked: Daemon.command("system-updates", "update", [])
            }
        }

        // Why a reboot is needed.
        Rectangle {
            visible: root.reboot.length > 0
            width: parent.width
            height: why.implicitHeight + Theme.spaceSmall * 2
            radius: Theme.radiusField
            color: Theme.surface

            Symbol {
                id: sign

                x: Theme.spaceMedium
                anchors.verticalCenter: parent.verticalCenter
                name: "reboot"
                size: Theme.textHeadline
                color: Theme.danger
            }

            Column {
                id: why

                anchors.left: sign.right
                anchors.leftMargin: Theme.spaceMedium
                anchors.right: parent.right
                anchors.rightMargin: Theme.spaceMedium
                anchors.verticalCenter: parent.verticalCenter

                Text {
                    text: "Reboot needed"
                    color: Theme.foreground
                    font.pixelSize: Theme.textBody
                    font.family: Theme.fontFamily
                    font.weight: Theme.weightTitle
                }

                Text {
                    width: parent.width
                    wrapMode: Text.Wrap
                    text: root.reboot.map(reason => `${reason}.`).join("\n")
                    textFormat: Text.PlainText
                    color: Theme.muted
                    font.pixelSize: Theme.textCaption
                    font.family: Theme.fontFamily
                }
            }
        }

        Text {
            visible: root.problems.length > 0
            width: parent.width
            wrapMode: Text.Wrap
            text: root.problems.join("\n")
            textFormat: Text.PlainText
            color: Theme.danger
            font.pixelSize: Theme.textCaption
            font.family: Theme.fontFamily
        }
    }

    Text {
        anchors.centerIn: packages
        visible: rows.count === 0
        text: root.checkedAt === null ? "The first check comes a few minutes after the start" : "Nothing to update"
        color: Theme.muted
        font.pixelSize: Theme.textBody
        font.family: Theme.fontFamily
    }

    ListView {
        id: packages

        anchors.top: head.bottom
        anchors.topMargin: Theme.spaceMedium
        anchors.bottom: parent.bottom
        width: parent.width
        clip: true
        reuseItems: true
        boundsBehavior: Flickable.StopAtBounds
        model: rows

        ScrollFade {
            view: packages
        }

        WheelScroll {
            view: packages
        }

        section.property: "group"
        section.delegate: Item {
            id: heading

            required property string section

            width: ListView.view ? ListView.view.width : 0
            height: root.headingHeight

            SectionLabel {
                x: Theme.spaceSmall
                anchors.verticalCenter: parent.verticalCenter
                text: `${root.titles[heading.section] ?? heading.section} · ${root.groups[heading.section] ?? 0}`
            }
        }

        delegate: Item {
            id: row

            required property string group
            required property string name
            required property string before
            required property string after
            required property string mark

            width: ListView.view ? ListView.view.width : 0
            height: root.rowHeight

            Text {
                id: title

                x: Theme.spaceSmall
                anchors.verticalCenter: parent.verticalCenter
                width: Math.min(implicitWidth, parent.width * 0.45)
                elide: Text.ElideRight
                text: row.name
                textFormat: Text.PlainText
                color: Theme.foreground
                font.pixelSize: Theme.textBody
                font.family: Theme.fontFamily
                font.weight: row.mark === "" ? Theme.weightBody : Theme.weightTitle
            }

            Mark {
                id: chip

                anchors.left: title.right
                anchors.leftMargin: Theme.spaceSmall
                anchors.verticalCenter: parent.verticalCenter
                visible: row.mark !== ""
                text: root.marks[row.mark] ?? ""
            }

            Text {
                anchors.left: chip.visible ? chip.right : title.right
                anchors.leftMargin: Theme.spaceMedium
                anchors.right: parent.right
                anchors.rightMargin: Theme.spaceSmall
                anchors.verticalCenter: parent.verticalCenter
                horizontalAlignment: Text.AlignRight
                elide: Text.ElideLeft
                // Flatpak runtimes often have no version, or get a new build of
                // the same one.
                text: {
                    if (row.group === "rebuild")
                        return "";
                    if (row.after === "" || row.before === row.after)
                        return [row.after, "new build"].filter(part => part).join(", ");
                    return row.before === "" ? row.after : `${row.before} → ${row.after}`;
                }
                textFormat: Text.PlainText
                color: Theme.muted
                font.pixelSize: Theme.textCaption
                font.family: Theme.fontFamily
            }
        }
    }
}
