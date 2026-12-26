// PreferencesSearchTab.qml — 偏好设置：Omni-Bar 搜索指令与语法速查（支持分类筛选、关键词搜索与点击复制示例）
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import MiaoPic

ColumnLayout {
    id: searchTab

    property string filterQuery: ""
    property string activeCategory: "all" // "all" | "syntax" | "basic" | "ai" | "exif" | "smart"

    readonly property var categoryOptions: [
        { id: "all",    label: "全部" },
        { id: "syntax", label: "作用域与语法" },
        { id: "basic",  label: "基础属性" },
        { id: "ai",     label: "AI 参数" },
        { id: "exif",   label: "相机 EXIF" },
        { id: "smart",  label: "视觉与扩展" }
    ]

    readonly property var operatorCards: [
        { op: "=",     label: "等于 / 包含", hint: "逗号分隔为 OR" },
        { op: "+",     label: "大于",        hint: "星级与元数据含边界" },
        { op: "-",     label: "小于 / 最近", hint: "日期如 D-7d" },
        { op: "!",     label: "排除",        hint: "如 F!GIF / C!红" },
        { op: "~",     label: "数值区间",    hint: "如 W=1000~2000" },
        { op: "\"\"",  label: "精确词组",    hint: "双引号含空格短语" }
    ]

    readonly property var directiveGroups: [
        {
            id: "scope",
            category: "syntax",
            title: "搜索作用域前缀",
            items: [
                { token: "默认",  title: "当前目录树", desc: "不加前缀时，检索当前文件夹及全部子文件夹", examples: ["海报", "\"concept art\""] },
                { token: "A/",    title: "整个素材库", desc: "跨目录检索整个素材库（可紧贴或空格后接条件）", examples: ["A/W+2000", "A/ 赛博朋克"] },
                { token: "./",    title: "仅当前层",   desc: "只检索当前文件夹直接包含的素材，不含子目录", examples: ["./F=PNG", "./*+4"] },
                { token: "B/",    title: "白板范围",   desc: "仅检索已放入白板的素材，并同步匹配白板文字便签", examples: ["B/构图", "B/C=暖黄"] }
            ]
        },
        {
            id: "basic",
            category: "basic",
            title: "基础属性与画廊筛选",
            items: [
                { token: "W",   title: "图像宽度",   desc: "按像素宽度筛选，支持区间与简写 W1000~2000", examples: ["W+2000", "W=1000~2000"] },
                { token: "H",   title: "图像高度",   desc: "按像素高度筛选，支持 = + - ! ~ 操作符", examples: ["H+1080", "H=720~2160"] },
                { token: "R",   title: "宽高比",     desc: "支持 16:9 比例或小数；R+1.5 筛横图，R-0.8 筛竖图", examples: ["R=16:9", "R+1.5"] },
                { token: "S",   title: "文件体积",   desc: "支持 K / M / G 单位（1024 进制），无单位按字节", examples: ["S+5M", "S=500K~10M"] },
                { token: "F",   title: "文件格式",   desc: "支持逗号多选与别名自动展开（JPG/TIFF/HEIC/PSD/RAW）", examples: ["F=PNG,PSD", "F!GIF"] },
                { token: "T",   title: "标签筛选",   desc: "按标签名匹配，逗号分隔为 OR，输入 T= 自动联想", examples: ["T=人物,插画", "T!草稿"] },
                { token: "*",   title: "星级评分",   desc: "0–5 星精确、范围或排除筛选（+ / - 含边界）", examples: ["*=5", "*+4", "*=3~5"] },
                { token: "C",   title: "主色调",     desc: "支持中英文色名或 #HEX 色值，按视觉色差由近到远排序", examples: ["C=暖黄", "C=#2350D2", "C!红"] },
                { token: "D",   title: "导入日期",   desc: "支持相对天数 d/w/m（D-7d 最近 7 天）与绝对日期 YYYYMMDD", examples: ["D-7d", "D=7d~30d", "D+20260101"] },
                { token: "HDR", title: "HDR 动态范围", desc: "筛选 HDR/SDR 或细分格式（PQ / HLG / LINEAR / GAINMAP），也可用 C=HDR", examples: ["HDR=1", "HDR=PQ,HLG"] }
            ]
        },
        {
            id: "ai",
            category: "ai",
            title: "AI 生成参数检索",
            items: [
                { token: "MODEL",   title: "基础模型", desc: "按 AI 生图底模名称模糊匹配，支持逗号多选与 ! 排除", examples: ["MODEL=flux", "MODEL=sdxl,flux"] },
                { token: "GEN",     title: "生成工具", desc: "按工作流来源筛选（comfyui / a1111 / novelai / midjourney）", examples: ["GEN=comfyui", "GEN!a1111"] },
                { token: "LORA",    title: "LoRA 模型", desc: "检索使用了指定 LoRA 的作品，支持逗号多选与排除", examples: ["LORA=ghibli", "LORA!detail"] },
                { token: "STEPS",   title: "采样步数", desc: "按采样步数精确、阈值或区间筛选", examples: ["STEPS+20", "STEPS=20~35"] },
                { token: "CFG",     title: "引导系数", desc: "按 CFG Scale 数值或区间筛选", examples: ["CFG=7", "CFG=4~8"] },
                { token: "SAMPLER", title: "采样器",   desc: "按采样器名称筛选（如 euler / dpmpp / uni_pc）", examples: ["SAMPLER=euler", "SAMPLER=dpmpp"] },
                { token: "SEED",    title: "随机种子", desc: "按生成种子精确或子串检索同源出图", examples: ["SEED=998877"] }
            ]
        },
        {
            id: "exif",
            category: "exif",
            title: "相机 EXIF 拍摄参数",
            items: [
                { token: "CAMERA",   title: "相机机身", desc: "按品牌或机身型号筛选（如 SONY / Canon / Fujifilm）", examples: ["CAMERA=SONY", "CAMERA=ILCE-7M4"] },
                { token: "LENS",     title: "镜头型号", desc: "按镜头品牌或焦段标识筛选", examples: ["LENS=50mm", "LENS=24-70"] },
                { token: "ISO",      title: "感光度",   desc: "按 ISO 数值、上限或区间筛选", examples: ["ISO+800", "ISO=100~800"] },
                { token: "APERTURE", title: "光圈值",   desc: "支持数字或 f/ 写法（如 APERTURE-2.8 筛大光圈）", examples: ["APERTURE-2.8", "APERTURE=1.4~4"] },
                { token: "FOCAL",    title: "拍摄焦距", desc: "按等效/物理焦距（mm）精确或区间筛选", examples: ["FOCAL=50mm", "FOCAL=24~70"] },
                { token: "SHUTTER",  title: "快门速度", desc: "支持分数（1/500）与秒数（0.5s），数值越小快门越快", examples: ["SHUTTER-1/500", "SHUTTER=1/1000~1/60"] }
            ]
        },
        {
            id: "smart",
            category: "smart",
            title: "视觉搜图、图内文字与扩展",
            items: [
                { token: "?",      title: "自然语言视觉搜图", desc: "以英文 ? 或中文 ？ 开头描述画面并按回车搜索，可与前面指令胶囊联合过滤", examples: ["?雨夜霓虹街头", "?warm sunset portrait"] },
                { token: "OCR",    title: "图内文字检索",     desc: "检索海报、截图与参考图中已提取的 OCR 文字内容", examples: ["OCR=新品发布", "OCR!水印"] },
                { token: "SRC",    title: "来源与版权溯源",   desc: "按素材溯源分类筛选：ai / commercial / ref / unknown", examples: ["SRC=ai", "SRC=commercial"] },
                { token: "META:",  title: "插件扩展元数据",   desc: "通用格式 META:<键><操作符><值>，自动识别文本与数值区间", examples: ["META:ext.tier=premium", "META:ext.score+20"] },
                { token: "Ctrl+V", title: "剪贴板以图搜图",   desc: "搜索栏获得焦点时直接粘贴图片或图片文件，立即执行视觉相似搜图", examples: [] }
            ]
        },
        {
            id: "combos",
            category: "syntax",
            title: "常用组合示例（点击复制）",
            items: [
                { token: "精选大图", title: "全库高分高清参考图", desc: "宽度 > 2000px、PNG 或 JPG 格式且评分 ≥ 4 星", examples: ["A/W+2000 F=PNG,JPG *+4"] },
                { token: "暖色近作", title: "近 30 天暖色系横图", desc: "近一个月导入、主色调偏暖黄且画幅偏横版", examples: ["A/C=暖黄 D-30d R+1.5"] },
                { token: "AI 工作流", title: "ComfyUI Flux 高步数作品", desc: "按生成工具、底模与采样步数组合定位作品", examples: ["A/GEN=comfyui MODEL=flux STEPS+20"] },
                { token: "摄影人像", title: "大光圈中焦实拍原片", desc: "焦距 50~85mm、光圈 ≤ f/2.8 且排除 AI 来源", examples: ["A/FOCAL=50~85 APERTURE-2.8 SRC!ai"] }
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

        // 动态附加当前已安装插件注册的自定义搜索字段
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
                result.push({ id: "plugin-fields", title: "已安装插件扩展字段", items: pItems })
            }
        }

        return result
    }

    spacing: 12

    // 顶部搜索筛选条
    RowLayout {
        Layout.fillWidth: true
        Layout.minimumWidth: 0
        spacing: 8

        MTextField {
            id: directiveSearchField
            objectName: "searchGuideFilterInput"
            Layout.fillWidth: true
            fieldHeight: 32
            radius: 16
            leadingIconName: "search"
            clearable: true
            placeholder: "搜索指令、字段名或示例（如 C= / MODEL / 16:9）…"
            bgColor: Theme.bgInput
            focusBgColor: Theme.bgInputFocus
            borderColor: Theme.borderSubtle
            focusBorderColor: Theme.accent
            onEdited: (txt) => { searchTab.filterQuery = txt }
            onCleared: searchTab.filterQuery = ""
        }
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

    // 通用运算符速查卡（全部或语法分类下未搜索时展示）
    Rectangle {
        visible: (searchTab.activeCategory === "all" || searchTab.activeCategory === "syntax")
            && searchTab.filterQuery.trim().length === 0
        Layout.fillWidth: true
        Layout.minimumWidth: 0
        implicitHeight: opCardCol.implicitHeight + 24
        radius: Theme.radiusCard
        antialiasing: true
        color: Theme.bgSurfaceSubtle
        border.width: 1
        border.color: Theme.borderSubtle

        ColumnLayout {
            id: opCardCol
            anchors { left: parent.left; right: parent.right; top: parent.top; margins: 12 }
            spacing: 10

            RowLayout {
                Layout.fillWidth: true
                spacing: 8

                MText {
                    text: "通用运算符与组合规则"
                    color: Theme.textPrimary
                    fontSize: Theme.fontSizeSm
                    fontWeight: Theme.weightEmphasis
                }
                Item { Layout.fillWidth: true }
                MText {
                    text: "点击任意示例可复制"
                    color: Theme.textMuted
                    fontSize: Theme.fontSizeXs
                }
            }

            GridLayout {
                Layout.fillWidth: true
                columns: 3
                columnSpacing: 8
                rowSpacing: 8

                Repeater {
                    model: searchTab.operatorCards
                    delegate: Rectangle {
                        id: opTile
                        required property var modelData
                        Layout.fillWidth: true
                        Layout.preferredWidth: 1
                        implicitHeight: opRow.implicitHeight + 12
                        radius: Theme.radiusSm
                        color: Theme.bgChip

                        RowLayout {
                            id: opRow
                            anchors { left: parent.left; right: parent.right; verticalCenter: parent.verticalCenter; leftMargin: 9; rightMargin: 8 }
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

            MText {
                Layout.fillWidth: true
                text: "在顶部搜索栏输入指令后按空格即转为筛选胶囊；多个条件默认按 AND 联合过滤，指令内的逗号多值为 OR，大小写不敏感。"
                color: Theme.textMuted
                fontSize: Theme.fontSizeXs
                wrap: true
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
            spacing: 4

            // 分组标题栏（与快捷键页保持一致节奏）
            RowLayout {
                Layout.fillWidth: true
                Layout.topMargin: 12
                Layout.bottomMargin: 4
                Layout.leftMargin: 2
                spacing: 8

                MText {
                    text: String(grpCol.modelData.title)
                    color: Theme.textSecondary
                    fontSize: Theme.fontSizeXs
                    fontWeight: Theme.weightEmphasis
                }
                MText {
                    text: String(grpCol.modelData.items.length) + " 项"
                    color: Theme.textMuted
                    fontSize: Theme.fontSizeXs
                    fontFamily: Theme.fontMono
                    tabularNums: true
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
                    implicitHeight: Math.max(48, rowInner.implicitHeight + 16)
                    radius: Theme.radiusSm
                    antialiasing: true
                    color: rowHover.hovered ? Theme.bgHover : "transparent"
                    Behavior on color { ColorAnimation { duration: Theme.animMicro } }

                    HoverHandler { id: rowHover }

                    RowLayout {
                        id: rowInner
                        anchors {
                            left: parent.left
                            right: parent.right
                            verticalCenter: parent.verticalCenter
                            leftMargin: 10
                            rightMargin: 10
                        }
                        spacing: 12

                        // 固定宽度语法标识牌
                        Rectangle {
                            Layout.alignment: Qt.AlignTop
                            Layout.topMargin: 2
                            Layout.preferredWidth: 78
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

                        // 中间：标题 + 简明用法说明
                        ColumnLayout {
                            Layout.fillWidth: true
                            Layout.minimumWidth: 0
                            spacing: 2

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

                            // 可点击复制的指令示例胶囊
                            Flow {
                                visible: cmdRow.examples.length > 0
                                Layout.fillWidth: true
                                Layout.topMargin: 4
                                spacing: 6

                                Repeater {
                                    model: cmdRow.examples
                                    delegate: Rectangle {
                                        id: exChip
                                        required property string modelData
                                        implicitWidth: exChipRow.implicitWidth + 14
                                        implicitHeight: 22
                                        radius: 11
                                        antialiasing: true
                                        color: exMouse.pressed
                                            ? Theme.accentRing
                                            : (exMouse.containsMouse ? Theme.accentSoft : Theme.bgChip)
                                        border.width: 1
                                        border.color: exMouse.containsMouse ? Theme.accentRing : Theme.borderSubtle
                                        scale: exMouse.pressed ? 0.96 : 1.0
                                        Behavior on color { ColorAnimation { duration: Theme.animMicro } }
                                        Behavior on border.color { ColorAnimation { duration: Theme.animMicro } }
                                        Behavior on scale { NumberAnimation { duration: Theme.animInstant; easing.type: Easing.OutCubic } }

                                        RowLayout {
                                            id: exChipRow
                                            anchors.centerIn: parent
                                            spacing: 4

                                            MText {
                                                Layout.alignment: Qt.AlignVCenter
                                                text: exChip.modelData
                                                color: exMouse.containsMouse ? Theme.accentText : Theme.textBody
                                                fontFamily: Theme.fontMono
                                                fontSize: Theme.fontSize2xs
                                            }
                                            MIcon {
                                                Layout.alignment: Qt.AlignVCenter
                                                name: "copy"
                                                size: 10
                                                color: exMouse.containsMouse ? Theme.accentText : Theme.textMuted
                                                opacity: exMouse.containsMouse ? 1.0 : 0.65
                                            }
                                        }

                                        MouseArea {
                                            id: exMouse
                                            anchors.fill: parent
                                            hoverEnabled: true
                                            cursorShape: Qt.PointingHandCursor
                                            onClicked: AppShellController.copyText(
                                                exChip.modelData,
                                                "已复制搜索指令：" + exChip.modelData
                                            )
                                        }

                                        MTooltip {
                                            visible: exMouse.containsMouse
                                            text: "点击复制到剪贴板"
                                        }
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
        implicitHeight: 84

        MText {
            anchors.centerIn: parent
            text: "未找到匹配的搜索指令"
            color: Theme.textMuted
            fontSize: Theme.fontSizeSm
        }
    }
}
