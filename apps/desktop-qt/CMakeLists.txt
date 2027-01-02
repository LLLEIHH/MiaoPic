find_package(Qt6 6.8 REQUIRED COMPONENTS Core Gui Network Quick QuickControls2 QuickDialogs2 ShaderTools)
if(MIAOPIC_BUILD_TESTS)
    find_package(Qt6 6.8 REQUIRED COMPONENTS Test)
endif()

qt_standard_project_setup(REQUIRES 6.8)

# 统一在构建期将 Rust FFI 动态库与伴生工具同步到输出目录一次，
# 消除主程序与多个测试目标并发 POST_BUILD 拷贝同一文件的竞态。
if(MIAOPIC_IS_MULTI_CONFIG)
    set(_miaopic_stage_dir "${CMAKE_CURRENT_BINARY_DIR}/$<CONFIG>")
else()
    set(_miaopic_stage_dir "${CMAKE_CURRENT_BINARY_DIR}")
endif()

# ---- FFmpeg LGPL-shared 视频解码与音频引擎动态库（miaopic_video.dll，独立插件产物） ----
# 主程序 MiaoPic.exe 通过 VideoRuntimeLoader 纯 C ABI v2 按需动态加载插件目录中的 miaopic_video.dll，
# 零链接期耦合；仅在本地存在 FFmpeg SDK 时顺带编译 miaopic_video 供开发调试、单测与插件打包。
set(MIAOPIC_FFMPEG_ROOT "${CMAKE_SOURCE_DIR}/third_party/ffmpeg-win64"
    CACHE PATH "Path to FFmpeg LGPL-shared SDK (include/, lib/, bin/)")
set(_miaopic_ffmpeg_copy_cmds "")
set(_miaopic_stage_extra_deps "")
if(EXISTS "${MIAOPIC_FFMPEG_ROOT}/include/libavformat/avformat.h")
    add_library(miaopic_video SHARED
        src/video/MiaopicVideoAbi.h
        src/video/MiaopicVideoInternal.h
        src/video/MiaopicVideoProbe.cpp
        src/video/WasapiAudioOutput.h
        src/video/WasapiAudioOutput.cpp
        src/video/VideoDecoderEngine.h
        src/video/VideoDecoderEngine.cpp
        third_party/sonic/sonic.h
        third_party/sonic/sonic.c
    )
    target_compile_definitions(miaopic_video PRIVATE MIAOPIC_VIDEO_EXPORTS)
    target_include_directories(miaopic_video
        PUBLIC
            "${CMAKE_CURRENT_SOURCE_DIR}/src"
        PRIVATE
            "${MIAOPIC_FFMPEG_ROOT}/include"
            "${CMAKE_CURRENT_SOURCE_DIR}/third_party/sonic"
    )
    target_link_directories(miaopic_video PRIVATE "${MIAOPIC_FFMPEG_ROOT}/lib")
    target_link_libraries(miaopic_video PRIVATE
        avformat
        avcodec
        avutil
        swscale
        swresample
    )
    if(WIN32)
        target_link_libraries(miaopic_video PRIVATE ole32 uuid)
    endif()
    if(MSVC)
        target_compile_options(miaopic_video PRIVATE $<$<COMPILE_LANGUAGE:CXX>:/W4 /utf-8> $<$<COMPILE_LANGUAGE:C>:/W2 /utf-8>)
    else()
        target_compile_options(miaopic_video PRIVATE $<$<COMPILE_LANGUAGE:CXX>:-Wall -Wextra>)
    endif()

    # 开发态同步 5 个核心 FFmpeg LGPL 运行时 DLL 至构建目录以支持本地调试与 VideoPlaybackTest（生产打包脚本不携带）
    file(GLOB _miaopic_ffmpeg_dlls
        "${MIAOPIC_FFMPEG_ROOT}/bin/avcodec-*.dll"
        "${MIAOPIC_FFMPEG_ROOT}/bin/avformat-*.dll"
        "${MIAOPIC_FFMPEG_ROOT}/bin/avutil-*.dll"
        "${MIAOPIC_FFMPEG_ROOT}/bin/swscale-*.dll"
        "${MIAOPIC_FFMPEG_ROOT}/bin/swresample-*.dll"
    )
    foreach(_ff_dll IN LISTS _miaopic_ffmpeg_dlls)
        list(APPEND _miaopic_ffmpeg_copy_cmds
            COMMAND "${CMAKE_COMMAND}" -E copy_if_different "${_ff_dll}" "${_miaopic_stage_dir}"
        )
    endforeach()
    list(APPEND _miaopic_stage_extra_deps miaopic_video)
else()
    message(STATUS
        "未检测到 FFmpeg SDK (${MIAOPIC_FFMPEG_ROOT})，跳过可选插件库 miaopic_video 构建（主程序无需 FFmpeg 即可正常编译与运行）。")
endif()

add_custom_target(miaopic_stage_runtime ALL
    DEPENDS miaopic_ffi_build ${_miaopic_stage_extra_deps}
    COMMAND "${CMAKE_COMMAND}" -E make_directory "${_miaopic_stage_dir}"
    COMMAND "${CMAKE_COMMAND}" -E copy_if_different
        "${MIAOPIC_FFI_DLL}"
        "${_miaopic_stage_dir}"
    COMMAND "${CMAKE_COMMAND}" -E copy_if_different
        "${MIAOPIC_MCP_BRIDGE}"
        "${_miaopic_stage_dir}"
    COMMAND "${CMAKE_COMMAND}" -E copy_if_different
        "${MIAOPIC_AI_WORKER}"
        "${_miaopic_stage_dir}"
    ${_miaopic_ffmpeg_copy_cmds}
    COMMENT "Staging miaopic_ffi.dll, miaopic-mcp, miaopic-ai-worker (and optional dev FFmpeg plugin DLLs) into runtime output directory"
)

# 公共桥接与确定性布局索引静态库（无 GUI 依赖，供主程序与测试复用）
add_library(miaopic_bridge STATIC
    src/bridge/EngineHandle.h
    src/bridge/EngineHandle.cpp
    src/bridge/BridgeDispatcher.h
    src/bridge/BridgeDispatcher.cpp
    src/bridge/SafeCallbackRegistry.h
    src/layout/LayoutIndex.h
    src/layout/LayoutIndex.cpp
    src/models/BoardNodesModel.h
    src/models/BoardNodesModel.cpp
    src/models/FolderTreeModel.h
    src/models/FolderTreeModel.cpp
)
add_dependencies(miaopic_bridge miaopic_stage_runtime)

target_include_directories(miaopic_bridge PUBLIC
    "${CMAKE_CURRENT_SOURCE_DIR}/src"
)

target_link_libraries(miaopic_bridge PUBLIC
    Qt6::Core
    Qt6::Qml
    miaopic_ffi
)

if(MSVC)
    target_compile_options(miaopic_bridge PRIVATE /W4 /utf-8)
else()
    target_compile_options(miaopic_bridge PRIVATE -Wall -Wextra)
endif()

# 零协议栈异步图像提供器 + 平台窗口/字体 + RHI 渲染支持库
add_library(miaopic_providers STATIC
    src/providers/MediaCachePrimitives.h
    src/providers/MediaRegistry.h
    src/providers/MediaRegistry.cpp
    src/providers/MediaImageProvider.h
    src/providers/MediaImageProvider.cpp
    src/providers/ColorLutImageProvider.h
    src/providers/ColorLutImageProvider.cpp
    src/platform/DisplayColorProbe.h
    src/platform/DisplayColorProbe.cpp
    src/platform/DisplayTierProbe.h
    src/platform/DisplayTierProbe.cpp
    src/platform/FontLoader.h
    src/platform/FontLoader.cpp
    src/platform/FramelessWindowHelper.h
    src/platform/FramelessWindowHelper.cpp
    src/platform/SystemTrayHelper.h
    src/platform/SystemTrayHelper.cpp
    src/rendering/HdrRhiHelpers.h
    src/rendering/HdrUniformMath.h
    src/rendering/SGMaterialBase.h
    src/rendering/SGHdrImageMaterial.h
    src/rendering/SGHdrImageMaterial.cpp
    src/rendering/HdrViewportWindow.h
    src/rendering/HdrViewportWindow.cpp
    src/rendering/SGBoardGridMaterial.h
    src/rendering/SGBoardGridMaterial.cpp
    src/rendering/SGGrayscaleTextureMaterial.h
    src/rendering/SGGrayscaleTextureMaterial.cpp
    src/rendering/SGVideoNv12Material.h
    src/rendering/SGVideoNv12Material.cpp
    src/rendering/SGRoundedThumbMaterial.h
    src/rendering/SGRoundedThumbMaterial.cpp
)

target_include_directories(miaopic_providers PUBLIC
    "${CMAKE_CURRENT_SOURCE_DIR}/src"
)

target_link_libraries(miaopic_providers PUBLIC
    Qt6::Core
    Qt6::Gui
    Qt6::GuiPrivate
    Qt6::Quick
    miaopic_bridge
)

if(WIN32)
    target_link_libraries(miaopic_providers PUBLIC dwmapi gdi32 user32 comctl32 dxgi shell32)
endif()

if(MSVC)
    target_compile_options(miaopic_providers PRIVATE /W4 /utf-8)
else()
    target_compile_options(miaopic_providers PRIVATE -Wall -Wextra)
endif()

# ---- 共享控制器、自定义 Quick Item、AppCoordinator 与 MiaoPic QML 模块静态库 ----
# 主程序、独立烟测程序与全部 Qt 集成测试均直接链接此静态库，彻底消除控制器源码跨 10+ 目标重复编译。
set_source_files_properties(qml/Main.qml PROPERTIES QT_RESOURCE_ALIAS Main.qml)
set_source_files_properties(qml/theme/Theme.qml PROPERTIES
    QT_RESOURCE_ALIAS Theme.qml
    QT_QML_SINGLETON_TYPE TRUE
)
set_source_files_properties(qml/theme/ShortcutRegistry.qml PROPERTIES
    QT_RESOURCE_ALIAS ShortcutRegistry.qml
    QT_QML_SINGLETON_TYPE TRUE
)
set_source_files_properties(qml/theme/SolidIconCatalog.qml PROPERTIES
    QT_RESOURCE_ALIAS SolidIconCatalog.qml
    QT_QML_SINGLETON_TYPE TRUE
)

# 基础极简组件库（Monolith Glass）
set(_qml_components
    qml/components/FolderCardAtlas.qml
    qml/components/GlassFolderCard.qml
    qml/components/GlassSurface.qml
    qml/components/GlassSliderRow.qml
    qml/components/GlassColorSwatchRow.qml
    qml/components/InlineColorPicker.qml
    qml/components/MButton.qml
    qml/components/MConfirmModal.qml
    qml/components/MGlassPopover.qml
    qml/components/MGlassSplitModal.qml
    qml/components/MIcon.qml
    qml/components/MIconButton.qml
    qml/components/MInlineRenameBox.qml
    qml/components/MOptionChipsRow.qml
    qml/components/MPill.qml
    qml/components/MScrollBar.qml
    qml/components/MSettingsRow.qml
    qml/components/MSlidingNavGroup.qml
    qml/components/MStarRatingRow.qml
    qml/components/MText.qml
    qml/components/MTextField.qml
    qml/components/MToggleSwitch.qml
    qml/components/MTooltip.qml
    qml/components/MModal.qml
    qml/components/MWarningCard.qml
    qml/components/MContextMenu.qml
    qml/components/MContextMenuItem.qml
    qml/components/MContextSeparator.qml
    qml/components/FolderColorMenuRow.qml
    qml/components/MToast.qml
    qml/components/DockNoticeBanner.qml
    qml/components/WindowCaptionButtons.qml
)
foreach(_f IN LISTS _qml_components)
    get_filename_component(_name "${_f}" NAME)
    set_source_files_properties("${_f}" PROPERTIES QT_RESOURCE_ALIAS "${_name}")
endforeach()

# 主界面悬浮面板
set(_qml_panels
    qml/panels/GlobalShortcuts.qml
    qml/panels/AppModalsHost.qml
    qml/panels/TopSearchHud.qml
    qml/panels/VisualFilterBar.qml
    qml/panels/HueExplorerBar.qml
    qml/panels/CommandPaletteModal.qml
    qml/panels/DuplicateStudioModal.qml
    qml/panels/BatchExportModal.qml
    qml/panels/LibraryInsightsModal.qml
    qml/panels/OmniBarShell.qml
    qml/panels/OmniHintPopover.qml
    qml/panels/AppSidebar.qml
    qml/panels/LibrarySwitcher.qml
    qml/panels/LibraryManagerModal.qml
    qml/panels/BoardSidebarPanel.qml
    qml/panels/BoardTextDockBar.qml
    qml/panels/BoardImageDockBar.qml
    qml/panels/BoardTextWeightPopover.qml
    qml/panels/BoardTextBoxPopover.qml
    qml/panels/BoardMenuIconBar.qml
    qml/panels/BoardMenuSwatchBar.qml
    qml/panels/BoardLayerOrderRow.qml
    qml/panels/BoardImageCropOverlay.qml
    qml/panels/BoardImageMenu.qml
    qml/panels/BoardMultiMenu.qml
    qml/panels/BoardContextMenu.qml
    qml/panels/BoardShortcuts.qml
    qml/panels/BoardWindow.qml
    qml/panels/SmartFolderPanel.qml
    qml/panels/FolderTreePanel.qml
    qml/panels/TagFilterPanel.qml
    qml/panels/BottomDock.qml
    qml/panels/MultiSelectBar.qml
    qml/panels/FloatingInspector.qml
    qml/panels/InspectorFolders.qml
    qml/panels/FolderPickerPopup.qml
    qml/panels/InspectorExifPanel.qml
    qml/panels/InspectorAiMetaPanel.qml
    qml/panels/InspectorPluginPanel.qml
    qml/panels/PluginActionDialog.qml
    qml/panels/PluginCardItem.qml
    qml/panels/PluginStoreCardItem.qml
    qml/panels/PluginSettingsForm.qml
    qml/panels/PluginImportPreviewCard.qml
    qml/panels/PluginManagerModal.qml
    qml/panels/SyncModal.qml
    qml/panels/TagEditor.qml
    qml/panels/NoteEditor.qml
    qml/panels/LibraryLockModal.qml
    qml/panels/OfflineBanner.qml
    qml/panels/ImportProgressBar.qml
    qml/panels/ImportModal.qml
    qml/panels/TrashConfirmModal.qml
    qml/panels/FolderActionModal.qml
    qml/panels/FolderColorPickerModal.qml
    qml/panels/IndexedFolderActionModal.qml
    qml/panels/AssetFolderSubMenu.qml
    qml/panels/FolderMoveSubMenu.qml
    qml/panels/AssetOpenWithSubMenu.qml
    qml/panels/AssetContextMenu.qml
    qml/panels/ConvertFormatModal.qml
    qml/panels/RenameAssetModal.qml
    qml/panels/CompareOverlay.qml
    qml/panels/PinnedPreviewWindow.qml
    qml/panels/BoardRefsModal.qml
    qml/panels/SystemTrashConfirmModal.qml
    qml/panels/GalleryOverlaysHost.qml
    qml/panels/LightboxOverlay.qml
    qml/panels/LightboxCreativeOverlay.qml
    qml/panels/LightboxCropSearchOverlay.qml
    qml/panels/LightboxBottomBar.qml
    qml/panels/LightboxHdrBar.qml
    qml/panels/LightboxVideoBar.qml
    qml/panels/LightboxFilmstrip.qml
    qml/panels/PreferencesModal.qml
    qml/panels/PreferencesAppearanceTab.qml
    qml/panels/PreferencesBrowseTab.qml
    qml/panels/PreferencesPerformanceTab.qml
    qml/panels/PreferencesColorTab.qml
    qml/panels/PreferencesWorkflowTab.qml
    qml/panels/PreferencesShortcutsTab.qml
    qml/panels/PreferencesSearchTab.qml
    qml/panels/PreferencesAboutTab.qml
    qml/panels/PreferencesAiTab.qml
    qml/panels/PreferencesLocalAiSection.qml
    qml/panels/PreferencesMcpTab.qml
    qml/panels/AiConfirmModal.qml
    qml/panels/AiDiffPreviewModal.qml
    qml/panels/AiSuggestedTagsModal.qml
    qml/panels/CullingStudioModal.qml
    qml/panels/ReferencePackModal.qml
    qml/panels/WatchInboxModal.qml
    qml/panels/AiChatSidebar.qml
    qml/panels/StackDrawerModal.qml
)
foreach(_f IN LISTS _qml_panels)
    get_filename_component(_name "${_f}" NAME)
    set_source_files_properties("${_f}" PROPERTIES QT_RESOURCE_ALIAS "${_name}")
endforeach()

# 视图页
set(_qml_views
    qml/views/GalleryShellView.qml
    qml/views/SubfolderGridSection.qml
    qml/views/BoardView.qml
    qml/views/BoardNodeItem.qml
    qml/views/BoardToolbar.qml
    qml/views/MasonryCardItem.qml
)
foreach(_f IN LISTS _qml_views)
    get_filename_component(_name "${_f}" NAME)
    set_source_files_properties("${_f}" PROPERTIES QT_RESOURCE_ALIAS "${_name}")
endforeach()

qt_add_library(miaopic_controllers STATIC)

qt_add_qml_module(miaopic_controllers
    URI MiaoPic
    VERSION 1.0
    RESOURCE_PREFIX "/qt/qml"
    OUTPUT_DIRECTORY "${CMAKE_CURRENT_BINARY_DIR}/MiaoPic"
    DEPENDENCIES
        QtQuick
    SOURCES
        src/app/AppCoordinator.h
        src/app/AppCoordinator.cpp
        src/layout/MasonrySourceBase.h
        src/platform/HdrDisplayMonitor.h
        src/platform/HdrDisplayMonitor.cpp
        src/controllers/ControllerCommon.h
        src/controllers/AppShellController.h
        src/controllers/AppShellController.cpp
        src/controllers/ColorController.h
        src/controllers/ColorController.cpp
        src/controllers/EngineController.h
        src/controllers/EngineController.cpp
        src/controllers/LibraryController.h
        src/controllers/LibraryController.cpp
        src/controllers/LibraryControllerOps.cpp
        src/controllers/LibraryControllerFilters.cpp
        src/controllers/ImportController.h
        src/controllers/ImportController.cpp
        src/controllers/ImportClipboard.cpp
        src/controllers/OrganizeController.h
        src/controllers/OrganizeController.cpp
        src/controllers/OrganizeControllerOps.cpp
        src/controllers/SearchController.h
        src/controllers/SearchController.cpp
        src/controllers/TransferController.h
        src/controllers/TransferController.cpp
        src/controllers/BoardController.h
        src/controllers/BoardController.cpp
        src/controllers/BoardControllerOps.cpp
        src/controllers/BoardControllerGeo.cpp
        src/controllers/BoardControllerStyle.cpp
        src/controllers/BoardControllerActions.cpp
        src/controllers/BoardControllerExport.cpp
        src/controllers/BoardExportHelper.h
        src/controllers/BoardExportHelper.cpp
        src/controllers/PluginController.h
        src/controllers/PluginController.cpp
        src/controllers/PluginControllerOps.cpp
        src/controllers/PluginControllerImport.cpp
        src/controllers/PluginStoreController.h
        src/controllers/PluginStoreController.cpp
        src/controllers/AiMcpController.h
        src/controllers/AiMcpController.cpp
        src/controllers/AiMcpControllerM2.cpp
        src/controllers/AiMcpControllerM3.cpp
        src/controllers/AiMcpControllerE1.cpp
        src/controllers/AiMcpControllerE2.cpp
        src/controllers/AiMcpControllerE3.cpp
        src/controllers/AiMcpControllerE4.cpp
        src/controllers/SyncLanNotifier.h
        src/controllers/SyncLanNotifier.cpp
        src/controllers/SyncController.h
        src/controllers/SyncController.cpp
        src/controllers/SyncControllerOps.cpp
        src/controllers/AssetContextController.h
        src/controllers/AssetContextController.cpp
        src/controllers/AssetContextControllerOps.cpp
        src/controllers/StudioController.h
        src/controllers/StudioController.cpp
        src/controllers/UpdateController.h
        src/controllers/UpdateController.cpp
        src/controllers/MediaLabController.h
        src/controllers/MediaLabController.cpp
        src/items/MasonryViewportItem.h
        src/items/MasonryViewportItem.cpp
        src/items/MasonryViewportSelection.cpp
        src/items/MasonryViewportTransition.cpp
        src/items/MasonryThumbItem.h
        src/items/MasonryThumbItem.cpp
        src/items/BoardCanvasItem.h
        src/items/BoardCanvasItem.cpp
        src/items/HdrImageItem.h
        src/items/HdrImageItem.cpp
        src/items/TiledImageItem.h
        src/items/TiledImageItem.cpp
        src/items/AnimatedImageItem.h
        src/items/AnimatedImageItem.cpp
        src/items/VideoPlayerItem.h
        src/items/VideoPlayerItem.cpp
        src/video/VideoRuntimeLoader.h
        src/video/VideoRuntimeLoader.cpp
    QML_FILES
        qml/Main.qml
        qml/theme/Theme.qml
        qml/theme/ShortcutRegistry.qml
        qml/theme/SolidIconCatalog.qml
        ${_qml_components}
        ${_qml_panels}
        ${_qml_views}
)

# 编译 GLSL 440 着色器为跨平台 .qsb（开启 BATCHABLE 供 Qt 6 Scene Graph 合批渲染）
qt_add_shaders(miaopic_controllers "miaopic_sg_shaders"
    BATCHABLE
    PREFIX "/qt/qml/MiaoPic"
    BASE "${CMAKE_CURRENT_SOURCE_DIR}"
    FILES
        shaders/hdr_image.vert
        shaders/hdr_image.frag
        shaders/board_bg.vert
        shaders/board_bg.frag
        shaders/tex_grayscale.vert
        shaders/tex_grayscale.frag
        shaders/video_nv12.vert
        shaders/video_nv12.frag
        shaders/rounded_clip.vert
        shaders/rounded_clip.frag
)

# 编译 QML ShaderEffect 专用严格蒙版、图标着色与玻璃高光着色器
qt_add_shaders(miaopic_controllers "miaopic_effect_shaders"
    PREFIX "/qt/qml/MiaoPic"
    BASE "${CMAKE_CURRENT_SOURCE_DIR}"
    FILES
        shaders/icon_tint.vert
        shaders/icon_tint.frag
        shaders/icon_color.frag
        shaders/folder_backplate.frag
        shaders/folder_glass_front.frag
        shaders/folder_sheet.frag
        shaders/glass_shadow.frag
        shaders/glass_rim.frag
        shaders/glass_acrylic.frag
        shaders/checker_bg.frag
)

# 嵌入多分辨率应用图标（miao.png），供左上角标题栏、任务栏与 Alt+Tab 高分无损显示
qt_add_resources(miaopic_controllers "miaopic_app_icons"
    PREFIX "/qt/qml/MiaoPic"
    BASE "${CMAKE_CURRENT_SOURCE_DIR}/resources"
    FILES
        resources/icons/app-icon-16.png
        resources/icons/app-icon-24.png
        resources/icons/app-icon-32.png
        resources/icons/app-icon-48.png
        resources/icons/app-icon-64.png
        resources/icons/app-icon-128.png
        resources/icons/app-icon-256.png
)

target_include_directories(miaopic_controllers PUBLIC
    "${CMAKE_CURRENT_SOURCE_DIR}/src"
    "${CMAKE_CURRENT_SOURCE_DIR}/src/app"
    "${CMAKE_CURRENT_SOURCE_DIR}/src/controllers"
    "${CMAKE_CURRENT_SOURCE_DIR}/src/items"
    "${CMAKE_CURRENT_SOURCE_DIR}/src/platform"
)

target_link_libraries(miaopic_controllers PUBLIC
    Qt6::Core
    Qt6::Gui
    Qt6::Network
    Qt6::Qml
    Qt6::Quick
    Qt6::QuickControls2
    Qt6::QuickDialogs2
    miaopic_providers
)

if(WIN32)
    target_link_libraries(miaopic_controllers PUBLIC ole32 uuid shell32)
endif()

if(MSVC)
    target_compile_options(miaopic_controllers PRIVATE /W4 /utf-8)
else()
    target_compile_options(miaopic_controllers PRIVATE -Wall -Wextra)
endif()

# ---- Qt 6 Quick 桌面主程序 ----
set(_miaopic_app_sources
    src/main.cpp
)
if(WIN32)
    list(APPEND _miaopic_app_sources resources/miaopic.rc)
endif()

qt_add_executable(MiaoPic
    ${_miaopic_app_sources}
)

target_link_libraries(MiaoPic PRIVATE
    miaopic_controllers
    miaopic_controllersplugin
)

if(MSVC)
    target_compile_options(MiaoPic PRIVATE /W4 /utf-8)
else()
    target_compile_options(MiaoPic PRIVATE -Wall -Wextra)
endif()

set_target_properties(MiaoPic PROPERTIES
    WIN32_EXECUTABLE TRUE
)

# 自动部署 Qt 运行时（发布态）或在开发态生成 qt.conf 指向本地 Qt SDK 插件/QML 路径
if(WIN32)
    get_target_property(_qt_qmake_location Qt6::qmake IMPORTED_LOCATION)
    get_filename_component(_qt_bin_dir "${_qt_qmake_location}" DIRECTORY)
    get_filename_component(_qt_prefix_dir "${_qt_bin_dir}" DIRECTORY)

    if(MIAOPIC_DEPLOY_QT)
        find_program(WINDEPLOYQT_EXECUTABLE windeployqt HINTS "${_qt_bin_dir}")
        if(WINDEPLOYQT_EXECUTABLE)
            add_custom_command(TARGET MiaoPic POST_BUILD
                COMMAND "${WINDEPLOYQT_EXECUTABLE}"
                    "$<IF:$<CONFIG:Debug>,--debug,--release>"
                    --no-translations
                    --no-opengl-sw
                    --no-compiler-runtime
                    --qmldir "${CMAKE_CURRENT_SOURCE_DIR}/qml"
                    "$<TARGET_FILE:MiaoPic>"
                COMMENT "Deploying Qt 6 Quick runtime with windeployqt"
            )
        endif()
    else()
        file(GENERATE
            OUTPUT "$<TARGET_FILE_DIR:MiaoPic>/qt.conf"
            CONTENT "[Paths]\nPrefix = ${_qt_prefix_dir}\n"
        )
    endif()
endif()

# ---- C++ / FFI 集成单元测试、压测与独立 UI 烟测 ----
if(MIAOPIC_BUILD_TESTS)
    get_target_property(_qt_qmake_location Qt6::qmake IMPORTED_LOCATION)
    get_filename_component(_qt_bin_dir "${_qt_qmake_location}" DIRECTORY)

    function(miaopic_add_unit_test target_name source_file)
        qt_add_executable(${target_name} "${source_file}")
        target_link_libraries(${target_name} PRIVATE Qt6::Test ${ARGN})
        if(MSVC)
            target_compile_options(${target_name} PRIVATE /W4 /utf-8)
        else()
            target_compile_options(${target_name} PRIVATE -Wall -Wextra)
        endif()
        add_test(NAME ${target_name} COMMAND ${target_name})
    endfunction()

    miaopic_add_unit_test(BridgeTest tests/BridgeTest.cpp miaopic_controllers)
    miaopic_add_unit_test(MediaProviderTest tests/MediaProviderTest.cpp miaopic_providers)
    miaopic_add_unit_test(LayoutBenchmarkTest tests/LayoutBenchmarkTest.cpp miaopic_bridge)
    miaopic_add_unit_test(AppShellTest tests/AppShellTest.cpp miaopic_controllers)
    miaopic_add_unit_test(LibraryImportTest tests/LibraryImportTest.cpp miaopic_controllers)
    miaopic_add_unit_test(OrganizeTest tests/OrganizeTest.cpp miaopic_controllers)
    miaopic_add_unit_test(SearchSmartFolderTest tests/SearchSmartFolderTest.cpp miaopic_controllers)
    miaopic_add_unit_test(LightboxTransferTest tests/LightboxTransferTest.cpp miaopic_controllers)
    miaopic_add_unit_test(BoardTest tests/BoardTest.cpp miaopic_controllers)
    miaopic_add_unit_test(PluginTest tests/PluginTest.cpp miaopic_controllers)
    miaopic_add_unit_test(SyncLibraryTest tests/SyncLibraryTest.cpp miaopic_controllers)
    miaopic_add_unit_test(AssetContextTest tests/AssetContextTest.cpp miaopic_controllers)
    miaopic_add_unit_test(VideoPlaybackTest tests/VideoPlaybackTest.cpp miaopic_controllers)

    # 独立端到端 UI 烟测二进制（已彻底剥离出生产版 MiaoPic.exe）
    qt_add_executable(MiaoPicSmokeTest tests/SmokeTest.cpp)
    target_link_libraries(MiaoPicSmokeTest PRIVATE
        miaopic_controllers
        miaopic_controllersplugin
        Qt6::Test
    )
    if(MSVC)
        target_compile_options(MiaoPicSmokeTest PRIVATE /W4 /utf-8)
    else()
        target_compile_options(MiaoPicSmokeTest PRIVATE -Wall -Wextra)
    endif()
    add_test(NAME MiaoPicSmokeTest COMMAND MiaoPicSmokeTest)

    if(WIN32)
        set_tests_properties(BridgeTest LayoutBenchmarkTest PROPERTIES
            ENVIRONMENT_MODIFICATION "PATH=path_list_prepend:${_qt_bin_dir}"
        )
        set_tests_properties(
            MediaProviderTest AppShellTest LibraryImportTest OrganizeTest
            SearchSmartFolderTest LightboxTransferTest BoardTest PluginTest
            SyncLibraryTest AssetContextTest VideoPlaybackTest MiaoPicSmokeTest
            PROPERTIES
                ENVIRONMENT "QT_QPA_PLATFORM=offscreen"
                ENVIRONMENT_MODIFICATION "PATH=path_list_prepend:${_qt_bin_dir}"
        )
    endif()
endif()
