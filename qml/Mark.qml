import QtQuick
import qs.island

// A small pill with an icon, a word, or both: what sets a package apart, or
// what the system needs.
Rectangle {
    id: root

    property string icon: ""
    property string text: ""
    property color tint: Theme.accent

    implicitWidth: content.implicitWidth + Theme.spaceSmall * 2
    implicitHeight: Theme.textCaption + Theme.spaceSmall
    radius: height / 2
    color: Qt.alpha(tint, 0.18)

    Row {
        id: content

        anchors.centerIn: parent
        spacing: Theme.spaceTiny

        Symbol {
            anchors.verticalCenter: parent.verticalCenter
            visible: root.icon !== ""
            name: root.icon
            size: Theme.textBody
            color: root.tint
        }

        Text {
            anchors.verticalCenter: parent.verticalCenter
            visible: text !== ""
            text: root.text
            textFormat: Text.PlainText
            color: root.tint
            font.pixelSize: Theme.textCaption
            font.family: Theme.fontFamily
            font.weight: Theme.weightLabel
        }
    }
}
