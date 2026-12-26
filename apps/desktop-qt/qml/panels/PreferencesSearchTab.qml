// PreferencesSearchTab.qml — 偏好设置：面向用户的精简搜索指令速查（点击示例即复制，零逐项 Popup/SVG 开销）
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import MiaoPic

ColumnLayout {
    id: searchTab

    property string filterQuery: ""
    property string activeCategory: "all" // "all" | "basic" | "syntax" | "ai" | "exif" | "smart"

    readonly property var categoryOptions: [
        { id: "all",    label: "全部" },
        { id: "basic",  label: "基础筛选" },
        { id: "syntax", label: "范围与组合" },
        { id: "ai",     label: "AI 生图" },
        { id: "exif",   label: "相机参数" },
        { id: "smart",  label: "识图与扩展" }
    ]

    readonly property var operatorCards: [
        { op: "=",    label: "等于 / 多选", hint: "逗号隔开多个值" },
        { op: "+",    label: "大于",        hint: "如 W+2000" },
        { op: "-",    label: "小于 / 最近", hint: "如 D-7d" },
        { op: "!",    label: "排除",        hint: "如 F!GIF" },
        { op: "~",    label: "范围",        hint: "如 1000~2000" },
        { op: "\"\"", label: "精确短语",    hint: "包含空格的词" }
    ]

    readonly property var directiveGroups: [
        {
            id: "scope",
            category: "syntax",
            title: "搜索范围",
            items: [
                { token: "默认", title: "当前文件夹", desc: "搜当前文件夹及子文件夹", examples: ["海报", "\"concept art\""] },
                { token: "A/",   title: "全部素材",   desc: "在整个素材库中搜索", examples: ["A/W+2000", "A/赛博朋克"] },
                { token: "./",   title: "仅当前层",   desc: "只搜当前文件夹，不含子文件夹", examples: ["./F=PNG", "./*+4"] },
                { token: "B/",   title: "白板素材",   desc: "只搜已加入白板的图片与便签", examples: ["B/构图", "B/C=暖黄"] }
            ]
        },
        {
            id: "basic",
            category: "basic",
            title: "基础筛选",
            items: [
                { token: "W",   title: "宽度",     desc: "按图片像素宽度筛选", examples: ["W+2000", "W=1000~2000"] },
                { token: "H",   title: "高度",     desc: "按图片像素高度筛选", examples: ["H+1080", "H=720~2160"] },
                { token: "R",   title: "宽高比",   desc: "比例或小数；+1.5 横图，-0.8 竖图", examples: ["R=16:9", "R+1.5"] },
                { token: "S",   title: "文件大小", desc: "支持 K / M / G 单位", examples: ["S+5M", "S=500K~10M"] },
                { token: "F",   title: "格式",     desc: "按文件格式筛选，支持逗号多选", examples: ["F=PNG,PSD", "F!GIF"] },
                { token: "T",   title: "标签",     desc: "按标签筛选，输入 T= 自动提示", examples: ["T=人物,插画", "T!草稿"] },
                { token: "*",   title: "评分",     desc: "按 0–5 星评分筛选", examples: ["*=5", "*+4", "*=3~5"] },
                { token: "C",   title: "颜色",     desc: "输入颜色名或色号，按相近度排序", examples: ["C=暖黄", "C=#2350D2", "C!红"] },
                { token: "D",   title: "导入时间", desc: "最近天数 d/w/m 或具体日期", examples: ["D-7d", "D=7d~30d", "D+20260101"] },
                { token: "HDR", title: "HDR 图片", desc: "筛选高动态范围图片", examples: ["HDR=1", "HDR=PQ,HLG"] }
            ]
        },
        {
            id: "ai",
            category: "ai",
            title: "AI 生图参数",
            items: [
                { token: "MODEL",   title: "模型",     desc: "按生图底模名称筛选", examples: ["MODEL=flux", "MODEL=sdxl,flux"] },
                { token: "GEN",     title: "生图工具", desc: "如 ComfyUI、A1111、Midjourney", examples: ["GEN=comfyui", "GEN!a1111"] },
                { token: "LORA",    title: "LoRA",     desc: "按使用的 LoRA 名称筛选", examples: ["LORA=ghibli", "LORA!detail"] },
                { token: "STEPS",   title: "步数",     desc: "按采样步数筛选", examples: ["STEPS+20", "STEPS=20~35"] },
                { token: "CFG",     title: "引导值",   desc: "按 CFG 数值筛选", examples: ["CFG=7", "CFG=4~8"] },
                { token: "SAMPLER", title: "采样器",   desc: "按采样器名称筛选", examples: ["SAMPLER=euler", "SAMPLER=dpmpp"] },
                { token: "SEED",    title: "种子",     desc: "查找相同随机种子的出图", examples: ["SEED=998877"] }
            ]
        },
        {
            id: "exif",
            category: "exif",
            title: "相机参数",
            items: [
                { token: "CAMERA",   title: "相机",   desc: "按品牌或机身型号筛选", examples: ["CAMERA=SONY", "CAMERA=ILCE-7M4"] },
                { token: "LENS",     title: "镜头",   desc: "按镜头型号或焦段筛选", examples: ["LENS=50mm", "LENS=24-70"] },
                { token: "ISO",      title: "感光度", desc: "按 ISO 数值筛选", examples: ["ISO+800", "ISO=100~800"] },
                { token: "APERTURE", title: "光圈",   desc: "数值越小光圈越大", examples: ["APERTURE-2.8", "APERTURE=1.4~4"] },
                { token: "FOCAL",    title: "焦距",   desc: "按拍摄焦距（mm）筛选", examples: ["FOCAL=50mm", "FOCAL=24~70"] },
                { token: "SHUTTER",  title: "快门",   desc: "支持分数或秒数", examples: ["SHUTTER-1/500", "SHUTTER=1/1000~1/60"] }
            ]
        },
        {
            id: "smart",
            category: "smart",
            title: "识图与扩展",
            items: [
                { token: "?",      title: "描述找图", desc: "以 ? 开头描述画面，按回车搜图", examples: ["?雨夜霓虹街头", "?日落人像"] },
                { token: "OCR",    title: "图内文字", desc: "搜索图片中识别出的文字", examples: ["OCR=新品发布", "OCR!水印"] },
                { token: "SRC",    title: "素材来源", desc: "按来源筛选：ai、commercial、ref", examples: ["SRC=ai", "SRC=commercial"] },
                { token: "META:",  title: "插件字段", desc: "按插件附加信息筛选", examples: ["META:ext.tier=premium"] },
                { token: "Ctrl+V", title: "粘贴搜图", desc: "在搜索栏直接粘贴图片查找相似图", examples: [] }
            ]
        },
        {
            id: "combos",
            category: "syntax",
            title: "常用组合",
            items: [
                { token: "精选大图", title: "全库高分大图", desc: "宽度 > 2000、PNG/JPG 且 4 星以上", examples: ["A/W+2000 F=PNG,JPG *+4"] },
                { token: "暖色横图", title: "近期暖色横图", desc: "近 30 天导入的暖黄色横版图片", examples: ["A/C=暖黄 D-30d R+1.5"] },
                { token: "AI 作品",  title: "ComfyUI Flux", desc: "ComfyUI 生成、Flux 模型、20 步以上", examples: ["A/GEN=comfyui MODEL=flux STEPS+20"] },
                { token: "人像实拍", title: "大光圈人像",   desc: "50–85mm、光圈 ≤ 2.8 且排除 AI", examples: ["A/FOCAL=50~85 APERTURE-2.8 SRC!ai"] }
            ]
        }
    ]

    readonly property var filteredGroups: {
        const q = searchTab.filterQuery.trim().toLowerCase()
        const cat = searchTab.activeCategory
        const result = []

        for (let g = 0; g < searchTab.directiveGroups.length; ++g) {
            const grp = searchTab.directiveGroups[g]
            if (cat !== "all" && String(grp.category) !== cat) continue
            const matched = []
            for (let i = 0; i < grp.items.length; ++i) {
                const it = grp.items[i]
                if (q.length > 0) {
                    const exStr = (it.examples || []).join(" ")
                    const hay = (
                        String(it.token || "") + " " +
                        String(it.title || "") + " " +
                        String(it.desc || "") + " " +
                        exStr + " " +
                        String(grp.title || "")
                    ).toLowerCase()
                    if (hay.indexOf(q) < 0) continue
                }
                matched.push(it)
            }
            if (matched.length > 0) {
                result.push({ id: grp.id, title: grp.title, items: matched })
            }
        }

        const pluginFields = PluginController.searchFields || []
        if (pluginFields.length > 0 && (cat === "all" || cat === "smart")) {
            const pItems = []
            for (let i = 0; i < pluginFields.length; ++i) {
                const pf = pluginFields[i]
                const fk = String(pf.fieldKey || "")
                const lbl = String(pf.label || fk)
                const op = String(pf.valueType || "") === "number" ? "+" : "="
                const hint = pf.hint ? String(pf.hint) : ("来自插件 " + String(pf.pluginId || ""))
                const sample = fk + op
                if (q.length > 0) {
                    const hay = (fk + " " + lbl + " " + hint + " " + sample).toLowerCase()
                    if (hay.indexOf(q) < 0) continue
                }
                pItems.push({ token: fk, title: lbl, desc: hint, examples: [sample] })
            }
            if (pItems.length > 0) {
                result.push({ id: "plugin-fields", title: "插件扩展字段", items: pItems })
            }
        }

        return result
    }

    spacing: 10

    // 顶部筛选条
    MTextField {
        id: directiveSearchField
        objectName: "searchGuideFilterInput"
        Layout.fillWidth: true
        fieldHeight: 32
        radius: 16
        leadingIconName: "search"
        clearable: true
        placeholder: "搜索指令或示例，如 W+2000、暖黄…"
        bgColor: Theme.bgInput
        focusBgColor: Theme.bgInputFocus
        borderColor: Theme.borderSubtle
        focusBorderColor: Theme.accent
        onEdited: (txt) => { searchTab.filterQuery = txt }
        onCleared: searchTab.filterQuery = ""
    }

    // 分类筛选胶囊条
    RowLayout {
        Layout.fillWidth: true
        Layout.minimumWidth: 0
        spacing: 6

        MOptionChipsRow {
            model: searchTab.categoryOptions
            currentValue: searchTab.activeCategory
            onSelected: (v) => { searchTab.activeCategory = String(v) }
        }

        Item { Layout.fillWidth: true }
    }

    // 常用符号速查卡
    Rectangle {
        visible: (searchTab.activeCategory === "all" || searchTab.activeCategory === "syntax")
            && searchTab.filterQuery.trim().length === 0
        Layout.fillWidth: true
        Layout.minimumWidth: 0
        implicitHeight: opCardCol.implicitHeight + 20
        radius: Theme.radiusCard
        antialiasing: true
        color: Theme.bgSurfaceSubtle
        border.width: 1
        border.color: Theme.borderSubtle

        ColumnLayout {
            id: opCardCol
            anchors { left: parent.left; right: parent.right; top: parent.top; margins: 10 }
            spacing: 8

            RowLayout {
                Layout.fillWidth: true
                spacing: 8

                MText {
                    text: "常用符号"
                    color: Theme.textPrimary
                    fontSize: Theme.fontSizeSm
                    fontWeight: Theme.weightEmphasis
                }
                Item { Layout.fillWidth: true }
                MText {
                    text: "输入指令按空格生效 · 点击示例可复制"
                    color: Theme.textMuted
                    fontSize: Theme.fontSizeXs
                }
            }

            GridLayout {
                Layout.fillWidth: true
                columns: 3
                columnSpacing: 8
                rowSpacing: 6

                Repeater {
                    model: searchTab.operatorCards
                    delegate: Rectangle {
                        id: opTile
                        required property var modelData
                        Layout.fillWidth: true
                        Layout.preferredWidth: 1
                        implicitHeight: opRow.implicitHeight + 10
                        radius: Theme.radiusSm
                        color: Theme.bgChip

                        RowLayout {
                            id: opRow
                            anchors { left: parent.left; right: parent.right; verticalCenter: parent.verticalCenter; leftMargin: 8; rightMargin: 8 }
                            spacing: 7

                            Rectangle {
                                Layout.alignment: Qt.AlignVCenter
                                implicitWidth: Math.max(24, opSym.implicitWidth + 10)
                                implicitHeight: 20
                                radius: 5
                                color: Theme.bgCard
                                border.width: 1
                                border.color: Theme.borderSubtle

                                MText {
                                    id: opSym
                                    anchors.centerIn: parent
                                    text: String(opTile.modelData.op)
                                    color: Theme.syntaxText
                                    fontFamily: Theme.fontMono
                                    fontSize: Theme.fontSizeXs
                                    fontWeight: Theme.weightEmphasis
                                }
                            }

                            ColumnLayout {
                                Layout.fillWidth: true
                                Layout.minimumWidth: 0
                                spacing: 1

                                MText {
                                    Layout.fillWidth: true
                                    text: String(opTile.modelData.label)
                                    color: Theme.textPrimary
                                    fontSize: Theme.fontSizeXs
                                    fontWeight: Theme.weightEmphasis
                                    elideRight: true
                                }
                                MText {
                                    Layout.fillWidth: true
                                    text: String(opTile.modelData.hint)
                                    color: Theme.textMuted
                                    fontSize: Theme.fontSize2xs
                                    elideRight: true
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    // 指令分组清单
    Repeater {
        model: searchTab.filteredGroups
        delegate: ColumnLayout {
            id: grpCol
            required property var modelData
            Layout.fillWidth: true
            Layout.minimumWidth: 0
            spacing: 2

            RowLayout {
                Layout.fillWidth: true
                Layout.topMargin: 10
                Layout.bottomMargin: 4
                Layout.leftMargin: 2
                spacing: 8

                MText {
                    text: String(grpCol.modelData.title)
                    color: Theme.textSecondary
                    fontSize: Theme.fontSizeXs
                    fontWeight: Theme.weightEmphasis
                }
                Rectangle {
                    Layout.fillWidth: true
                    implicitHeight: 1
                    color: Theme.borderSubtle
                }
            }

            Repeater {
                model: grpCol.modelData.items
                delegate: Rectangle {
                    id: cmdRow
                    required property var modelData
                    readonly property var examples: cmdRow.modelData.examples || []

                    Layout.fillWidth: true
                    Layout.minimumWidth: 0
                    implicitHeight: Math.max(42, rowInner.implicitHeight + 12)
                    radius: Theme.radiusSm
                    antialiasing: true
                    color: rowHover.hovered ? Theme.bgHover : "transparent"

                    HoverHandler { id: rowHover }

                    RowLayout {
                        id: rowInner
                        anchors {
                            left: parent.left
                            right: parent.right
                            verticalCenter: parent.verticalCenter
                            leftMargin: 8
                            rightMargin: 8
                        }
                        spacing: 10

                        // 指令标识
                        Rectangle {
                            Layout.alignment: Qt.AlignVCenter
                            Layout.preferredWidth: 74
                            implicitHeight: 24
                            radius: Theme.radiusXs
                            color: Theme.bgChip
                            border.width: 1
                            border.color: Theme.borderSubtle

                            MText {
                                anchors.centerIn: parent
                                width: parent.width - 8
                                horizontalAlignment: Text.AlignHCenter
                                text: String(cmdRow.modelData.token || "")
                                color: Theme.syntaxText
                                fontFamily: Theme.fontMono
                                fontSize: Theme.fontSizeXs
                                fontWeight: Theme.weightEmphasis
                                elideRight: true
                            }
                        }

                        // 标题 + 简短说明
                        ColumnLayout {
                            Layout.fillWidth: true
                            Layout.minimumWidth: 0
                            spacing: 1

                            MText {
                                Layout.fillWidth: true
                                text: String(cmdRow.modelData.title || "")
                                color: Theme.textPrimary
                                fontSize: Theme.fontSizeSm
                                fontWeight: Theme.weightEmphasis
                                elideRight: true
                            }

                            MText {
                                Layout.fillWidth: true
                                text: String(cmdRow.modelData.desc || "")
                                color: Theme.textMuted
                                fontSize: Theme.fontSizeXs
                                wrap: true
                            }
                        }

                        // 右侧可点击复制的轻量示例胶囊（无逐项 Tooltip/SVG ShaderEffect，极速实例化）
                        Flow {
                            visible: cmdRow.examples.length > 0
                            Layout.alignment: Qt.AlignVCenter
                            Layout.maximumWidth: 240
                            layoutDirection: Qt.RightToLeft
                            spacing: 5

                            Repeater {
                                model: cmdRow.examples
                                delegate: Rectangle {
                                    id: exChip
                                    required property string modelData
                                    implicitWidth: exLbl.implicitWidth + 14
                                    implicitHeight: 22
                                    radius: 11
                                    antialiasing: true
                                    color: exMouse.pressed
                                        ? Theme.accentRing
                                        : (exMouse.containsMouse ? Theme.accentSoft : Theme.bgChip)
                                    border.width: 1
                                    border.color: exMouse.containsMouse ? Theme.accentRing : Theme.borderSubtle

                                    MText {
                                        id: exLbl
                                        anchors.centerIn: parent
                                        text: exChip.modelData
                                        color: exMouse.containsMouse ? Theme.accentText : Theme.textBody
                                        fontFamily: Theme.fontMono
                                        fontSize: Theme.fontSize2xs
                                    }

                                    MouseArea {
                                        id: exMouse
                                        anchors.fill: parent
                                        hoverEnabled: true
                                        cursorShape: Qt.PointingHandCursor
                                        onClicked: AppShellController.copyText(
                                            exChip.modelData,
                                            "已复制：" + exChip.modelData
                                        )
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    // 无匹配结果提示
    Item {
        Layout.fillWidth: true
        visible: searchTab.filteredGroups.length === 0
        implicitHeight: 72

        MText {
            anchors.centerIn: parent
            text: "未找到匹配的指令"
            color: Theme.textMuted
            fontSize: Theme.fontSizeSm
        }
    }
}
