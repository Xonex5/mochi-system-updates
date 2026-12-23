import QtQuick
import qs.island

// The control center's card: how many updates wait, split by source, with a
// red mark when a reboot is needed and a count of the packages to rebuild.
Item {
    id: root

    property var payload: null
    readonly property int count: payload?.count ?? 0
    readonly property bool checked: (payload?.checked_at ?? null) !== null
    readonly property int rebuild: payload?.rebuild ?? 0
    readonly property bool reboot: (payload?.reboot ?? []).length > 0

    implicitWidth: 240
    implicitHeight: Theme.rowHeight

    Column {
        anchors.left: parent.left
        anchors.right: parent.right
        anchors.verticalCenter: parent.verticalCenter
        spacing: 2

        Item {
            width: parent.width
            height: Math.max(title.implicitHeight, badges.implicitHeight)

            Text {
                id: title

                anchors.left: parent.left
                anchors.right: badges.left
                anchors.rightMargin: Theme.spaceSmall
                anchors.verticalCenter: parent.verticalCenter
                elide: Text.ElideRight
                text: {
                    if (root.count > 0)
                        return root.count === 1 ? "1 update" : `${root.count} updates`;
                    if (root.checked)
                        return "Up to date";
                    return root.payload?.checking ? "Checking…" : "Not checked yet";
                }
                color: Theme.foreground
                font.pixelSize: Theme.textTitle
                font.family: Theme.fontFamily
                font.weight: Theme.weightTitle
            }

            Row {
                id: badges

                anchors.right: parent.right
                anchors.verticalCenter: parent.verticalCenter
                spacing: Theme.spaceTiny

                Mark {
                    visible: root.rebuild > 0
                    icon: "build"
                    text: String(root.rebuild)
                }

                Mark {
                    visible: root.reboot
                    icon: "reboot"
                    text: "Reboot"
                    tint: Theme.danger
                }
            }
        }

        // The split, or why there is none.
        Text {
            width: parent.width
            visible: text !== ""
            elide: Text.ElideRight
            text: {
                const split = (root.payload?.sources ?? []).filter(source => source.count > 0).map(source => `${source.title} ${source.count}`);
                return split.length > 0 ? split.join(" · ") : (root.payload?.errors ?? [])[0] ?? "";
            }
            textFormat: Text.PlainText
            color: Theme.muted
            font.pixelSize: Theme.textCaption
            font.family: Theme.fontFamily
        }
    }
}
