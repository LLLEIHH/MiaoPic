find_package(Qt6 6.8 REQUIRED COMPONENTS Core Gui Quick QuickControls2 QuickDialogs2 ShaderTools)
if(MIAOPIC_BUILD_TESTS)
    find_package(Qt6 6.8 REQUIRED COMPONENTS Test)
endif()

qt_standard_project_setup(REQUIRES 6.8)

# 公共桥接与确定性布局索引静态库（无 GUI 依赖，供主程序与测试复用）
add_library(miaopic_bridge STATIC
    src/bridge/EngineHandle.h
    src/bridge/EngineHandle.cpp
    src/bridge/BridgeDispatcher.h
    src/bridge/BridgeDispatcher.cpp
    src/layout/LayoutIndex.h
    src/layout/LayoutIndex.cpp
    src/models/FolderTreeModel.h
    src/models/FolderTreeModel.cpp
)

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
    src/providers/MediaRegistry.h
    src/providers/MediaRegistry.cpp
    src/providers/MediaImageProvider.h
    src/providers/MediaImageProvider.cpp
    src/platform/DisplayTierProbe.h
    src/platform/DisplayTierProbe.cpp
    src/platform/FontLoader.h
    src/platform/FontLoader.cpp
    src/platform/FramelessWindowHelper.h
    src/platform/FramelessWindowHelper.cpp
    src/rendering/SGHdrImageMaterial.h
    src/rendering/SGHdrImageMaterial.cpp
    src/rendering/HdrViewportWindow.h
    src/rendering/HdrViewportWindow.cpp
    src/rendering/SGBoardGridMaterial.h
    src/rendering/SGBoardGridMaterial.cpp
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
    target_link_libraries(miaopic_providers PUBLIC dwmapi user32 comctl32 dxgi)
endif()

if(MSVC)
    target_compile_options(miaopic_providers PRIVATE /W4 /utf-8)
else()
    target_compile_options(miaopic_providers PRIVATE -Wall -Wextra)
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

set_source_files_properties(qml/Main.qml PROPERTIES QT_RESOURCE_ALIAS Main.qml)
set_source_files_properties(qml/theme/Theme.qml PROPERTIES
    QT_RESOURCE_ALIAS Theme.qml
    QT_QML_SINGLETON_TYPE TRUE
)

# 基础极简组件库（Step 1.1 + Monolith Glass）
set(_qml_components
    qml/components/GlassFolderCard.qml
    qml/components/GlassSurface.qml
    qml/components/GlassSliderRow.qml
    qml/components/GlassColorSwatchRow.qml
    qml/components/InlineColorPicker.qml
    qml/components/MButton.qml
    qml/components/MIcon.qml
    qml/components/MIconButton.qml
    qml/components/MPill.qml
    qml/components/MScrollBar.qml
    qml/components/MText.qml
    qml/components/MTooltip.qml
    qml/components/MModal.qml
    qml/components/MContextMenu.qml
    qml/components/MContextMenuItem.qml
    qml/components/MContextSeparator.qml
    qml/components/FolderColorMenuRow.qml
    qml/components/MToast.qml
    qml/components/DockNoticeBanner.qml
)
foreach(_f IN LISTS _qml_components)
    get_filename_component(_name "${_f}" NAME)
    set_source_files_properties("${_f}" PROPERTIES QT_RESOURCE_ALIAS "${_name}")
endforeach()

# 主界面悬浮面板（Step 1.1 + Step 1.2 + Step 1.3 + Monolith Glass）
set(_qml_panels
    qml/panels/AppRail.qml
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
    qml/panels/BoardTextWeightPopover.qml
    qml/panels/BoardTextBoxPopover.qml
    qml/panels/SmartFolderPanel.qml
    qml/panels/FolderTreePanel.qml
    qml/panels/TagFilterPanel.qml
    qml/panels/BottomDock.qml
    qml/panels/MultiSelectBar.qml
    qml/panels/FloatingInspector.qml
    qml/panels/InspectorFolders.qml
    qml/panels/InspectorTransferBar.qml
    qml/panels/InspectorPluginPanel.qml
    qml/panels/PluginActionDialog.qml
    qml/panels/PluginCardItem.qml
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
    qml/panels/LightboxBottomBar.qml
    qml/panels/LightboxHdrBar.qml
    qml/panels/LightboxFilmstrip.qml
    qml/panels/ShortcutsModal.qml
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

qt_add_qml_module(MiaoPic
    URI MiaoPic
    VERSION 2.0
    RESOURCE_PREFIX "/qt/qml"
    DEPENDENCIES
        QtQuick
    SOURCES
        src/layout/MasonrySourceBase.h
        src/platform/HdrDisplayMonitor.h
        src/platform/HdrDisplayMonitor.cpp
        src/controllers/AppShellController.h
        src/controllers/AppShellController.cpp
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
        src/controllers/PluginController.h
        src/controllers/PluginController.cpp
        src/controllers/PluginControllerOps.cpp
        src/controllers/PluginControllerImport.cpp
        src/controllers/SyncController.h
        src/controllers/SyncController.cpp
        src/controllers/SyncControllerOps.cpp
        src/controllers/AssetContextController.h
        src/controllers/AssetContextController.cpp
        src/controllers/AssetContextControllerOps.cpp
        src/controllers/StudioController.h
        src/controllers/StudioController.cpp
        src/controllers/MediaLabController.h
        src/controllers/MediaLabController.cpp
        src/items/MasonryViewportItem.h
        src/items/MasonryViewportItem.cpp
        src/items/MasonryViewportSelection.cpp
        src/items/BoardCanvasItem.h
        src/items/BoardCanvasItem.cpp
        src/items/HdrImageItem.h
        src/items/HdrImageItem.cpp
    QML_FILES
        qml/Main.qml
        qml/theme/Theme.qml
        ${_qml_components}
        ${_qml_panels}
        ${_qml_views}
)

# 编译 GLSL 440 着色器为跨平台 .qsb（开启 BATCHABLE 供 Qt 6 Scene Graph 合批渲染）
qt_add_shaders(MiaoPic "miaopic_glyph_shaders"
    BATCHABLE
    PREFIX "/qt/qml/MiaoPic"
    BASE "${CMAKE_CURRENT_SOURCE_DIR}"
    FILES
        shaders/hdr_image.vert
        shaders/hdr_image.frag
        shaders/board_bg.vert
        shaders/board_bg.frag
)

# 编译 QML ShaderEffect 专用单通道 SDF 圆角裁切、严格蒙版与玻璃高光着色器
qt_add_shaders(MiaoPic "miaopic_effect_shaders"
    PREFIX "/qt/qml/MiaoPic"
    BASE "${CMAKE_CURRENT_SOURCE_DIR}"
    FILES
        shaders/rounded_clip.frag
        shaders/alpha_mask.frag
        shaders/vertical_fade.frag
        shaders/folder_sheet.frag
        shaders/glass_shadow.frag
        shaders/glass_rim.frag
        shaders/checker_bg.frag
        shaders/icon_tint.frag
)

# 嵌入多分辨率应用图标（neon-ai-cat），供左上角标题栏、任务栏与 Alt+Tab 高分无损显示
qt_add_resources(MiaoPic "miaopic_app_icons"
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

target_include_directories(MiaoPic PRIVATE
    "${CMAKE_CURRENT_SOURCE_DIR}/src"
    "${CMAKE_CURRENT_SOURCE_DIR}/src/controllers"
    "${CMAKE_CURRENT_SOURCE_DIR}/src/items"
    "${CMAKE_CURRENT_SOURCE_DIR}/src/platform"
)

target_link_libraries(MiaoPic PRIVATE
    Qt6::Core
    Qt6::Gui
    Qt6::Quick
    Qt6::QuickControls2
    Qt6::QuickDialogs2
    miaopic_providers
)

if(MSVC)
    target_compile_options(MiaoPic PRIVATE /W4 /utf-8)
else()
    target_compile_options(MiaoPic PRIVATE -Wall -Wextra)
endif()

set_target_properties(MiaoPic PROPERTIES
    WIN32_EXECUTABLE TRUE
)

# 复制 Rust FFI 动态库与官方插件 Sidecar 二进制到可执行文件同级目录
add_custom_command(TARGET MiaoPic POST_BUILD
    COMMAND "${CMAKE_COMMAND}" -E copy_if_different
        "${MIAOPIC_FFI_DLL}"
        "$<TARGET_FILE_DIR:MiaoPic>"
    COMMAND "${CMAKE_COMMAND}" -E copy_if_different
        "${MIAOPIC_PLUGIN_SIDECAR}"
        "$<TARGET_FILE_DIR:MiaoPic>"
    COMMENT "Copying miaopic_ffi.dll and miaopic-plugin-sidecar next to MiaoPic.exe"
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

# ---- C++ / FFI 集成单元测试与压测 ----
if(MIAOPIC_BUILD_TESTS)
    get_target_property(_qt_qmake_location Qt6::qmake IMPORTED_LOCATION)
    get_filename_component(_qt_bin_dir "${_qt_qmake_location}" DIRECTORY)

    qt_add_executable(BridgeTest
        tests/BridgeTest.cpp
        src/controllers/EngineController.h
        src/controllers/EngineController.cpp
    )
    target_include_directories(BridgeTest PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}/src")
    target_link_libraries(BridgeTest PRIVATE Qt6::Core Qt6::Qml Qt6::Test miaopic_bridge)
    if(MSVC)
        target_compile_options(BridgeTest PRIVATE /W4 /utf-8)
    endif()
    add_custom_command(TARGET BridgeTest POST_BUILD
        COMMAND "${CMAKE_COMMAND}" -E copy_if_different "${MIAOPIC_FFI_DLL}" "$<TARGET_FILE_DIR:BridgeTest>"
    )
    add_test(NAME BridgeTest COMMAND BridgeTest)

    qt_add_executable(MediaProviderTest
        tests/MediaProviderTest.cpp
    )
    target_include_directories(MediaProviderTest PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}/src")
    target_link_libraries(MediaProviderTest PRIVATE Qt6::Core Qt6::Gui Qt6::Quick Qt6::Test miaopic_providers)
    if(MSVC)
        target_compile_options(MediaProviderTest PRIVATE /W4 /utf-8)
    endif()
    add_custom_command(TARGET MediaProviderTest POST_BUILD
        COMMAND "${CMAKE_COMMAND}" -E copy_if_different "${MIAOPIC_FFI_DLL}" "$<TARGET_FILE_DIR:MediaProviderTest>"
    )
    add_test(NAME MediaProviderTest COMMAND MediaProviderTest)

    qt_add_executable(LayoutBenchmarkTest
        tests/LayoutBenchmarkTest.cpp
        src/layout/MasonrySourceBase.h
        src/controllers/MasonryLabController.h
        src/controllers/MasonryLabController.cpp
    )
    target_include_directories(LayoutBenchmarkTest PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}/src")
    target_link_libraries(LayoutBenchmarkTest PRIVATE Qt6::Core Qt6::Qml Qt6::Test miaopic_bridge)
    if(MSVC)
        target_compile_options(LayoutBenchmarkTest PRIVATE /W4 /utf-8)
    endif()
    add_custom_command(TARGET LayoutBenchmarkTest POST_BUILD
        COMMAND "${CMAKE_COMMAND}" -E copy_if_different "${MIAOPIC_FFI_DLL}" "$<TARGET_FILE_DIR:LayoutBenchmarkTest>"
    )
    add_test(NAME LayoutBenchmarkTest COMMAND LayoutBenchmarkTest)

    qt_add_executable(AppShellTest
        tests/AppShellTest.cpp
        src/platform/HdrDisplayMonitor.h
        src/platform/HdrDisplayMonitor.cpp
        src/controllers/AppShellController.h
        src/controllers/AppShellController.cpp
    )
    target_include_directories(AppShellTest PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}/src")
    target_link_libraries(AppShellTest PRIVATE Qt6::Core Qt6::Gui Qt6::Quick Qt6::Test miaopic_providers)
    if(MSVC)
        target_compile_options(AppShellTest PRIVATE /W4 /utf-8)
    endif()
    add_custom_command(TARGET AppShellTest POST_BUILD
        COMMAND "${CMAKE_COMMAND}" -E copy_if_different "${MIAOPIC_FFI_DLL}" "$<TARGET_FILE_DIR:AppShellTest>"
    )
    add_test(NAME AppShellTest COMMAND AppShellTest)

    qt_add_executable(LibraryImportTest
        tests/LibraryImportTest.cpp
        src/layout/MasonrySourceBase.h
        src/platform/HdrDisplayMonitor.h
        src/platform/HdrDisplayMonitor.cpp
        src/controllers/AppShellController.h
        src/controllers/AppShellController.cpp
        src/controllers/EngineController.h
        src/controllers/EngineController.cpp
        src/controllers/LibraryController.h
        src/controllers/LibraryController.cpp
        src/controllers/LibraryControllerOps.cpp
        src/controllers/LibraryControllerFilters.cpp
        src/controllers/ImportController.h
        src/controllers/ImportController.cpp
        src/controllers/ImportClipboard.cpp
    )
    target_include_directories(LibraryImportTest PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}/src")
    target_link_libraries(LibraryImportTest PRIVATE Qt6::Core Qt6::Gui Qt6::Quick Qt6::Test miaopic_providers)
    if(MSVC)
        target_compile_options(LibraryImportTest PRIVATE /W4 /utf-8)
    endif()
    add_custom_command(TARGET LibraryImportTest POST_BUILD
        COMMAND "${CMAKE_COMMAND}" -E copy_if_different "${MIAOPIC_FFI_DLL}" "$<TARGET_FILE_DIR:LibraryImportTest>"
    )
    add_test(NAME LibraryImportTest COMMAND LibraryImportTest)

    qt_add_executable(OrganizeTest
        tests/OrganizeTest.cpp
        src/layout/MasonrySourceBase.h
        src/platform/HdrDisplayMonitor.h
        src/platform/HdrDisplayMonitor.cpp
        src/controllers/AppShellController.h
        src/controllers/AppShellController.cpp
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
    )
    target_include_directories(OrganizeTest PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}/src")
    target_link_libraries(OrganizeTest PRIVATE Qt6::Core Qt6::Gui Qt6::Quick Qt6::Test miaopic_providers)
    if(MSVC)
        target_compile_options(OrganizeTest PRIVATE /W4 /utf-8)
    endif()
    add_custom_command(TARGET OrganizeTest POST_BUILD
        COMMAND "${CMAKE_COMMAND}" -E copy_if_different "${MIAOPIC_FFI_DLL}" "$<TARGET_FILE_DIR:OrganizeTest>"
    )
    add_test(NAME OrganizeTest COMMAND OrganizeTest)

    qt_add_executable(SearchSmartFolderTest
        tests/SearchSmartFolderTest.cpp
        src/layout/MasonrySourceBase.h
        src/platform/HdrDisplayMonitor.h
        src/platform/HdrDisplayMonitor.cpp
        src/controllers/AppShellController.h
        src/controllers/AppShellController.cpp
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
    )
    target_include_directories(SearchSmartFolderTest PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}/src")
    target_link_libraries(SearchSmartFolderTest PRIVATE Qt6::Core Qt6::Gui Qt6::Quick Qt6::Test miaopic_providers)
    if(MSVC)
        target_compile_options(SearchSmartFolderTest PRIVATE /W4 /utf-8)
    endif()
    add_custom_command(TARGET SearchSmartFolderTest POST_BUILD
        COMMAND "${CMAKE_COMMAND}" -E copy_if_different "${MIAOPIC_FFI_DLL}" "$<TARGET_FILE_DIR:SearchSmartFolderTest>"
    )
    add_test(NAME SearchSmartFolderTest COMMAND SearchSmartFolderTest)

    qt_add_executable(LightboxTransferTest
        tests/LightboxTransferTest.cpp
        src/layout/MasonrySourceBase.h
        src/platform/HdrDisplayMonitor.h
        src/platform/HdrDisplayMonitor.cpp
        src/controllers/AppShellController.h
        src/controllers/AppShellController.cpp
        src/controllers/EngineController.h
        src/controllers/EngineController.cpp
        src/controllers/LibraryController.h
        src/controllers/LibraryController.cpp
        src/controllers/LibraryControllerOps.cpp
        src/controllers/LibraryControllerFilters.cpp
        src/controllers/ImportController.h
        src/controllers/ImportController.cpp
        src/controllers/ImportClipboard.cpp
        src/controllers/MasonryLabController.h
        src/controllers/MasonryLabController.cpp
        src/controllers/TransferController.h
        src/controllers/TransferController.cpp
        src/items/MasonryViewportItem.h
        src/items/MasonryViewportItem.cpp
        src/items/MasonryViewportSelection.cpp
    )
    target_include_directories(LightboxTransferTest PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}/src")
    target_link_libraries(LightboxTransferTest PRIVATE Qt6::Core Qt6::Gui Qt6::Quick Qt6::Test miaopic_providers)
    if(MSVC)
        target_compile_options(LightboxTransferTest PRIVATE /W4 /utf-8)
    endif()
    add_custom_command(TARGET LightboxTransferTest POST_BUILD
        COMMAND "${CMAKE_COMMAND}" -E copy_if_different "${MIAOPIC_FFI_DLL}" "$<TARGET_FILE_DIR:LightboxTransferTest>"
    )
    add_test(NAME LightboxTransferTest COMMAND LightboxTransferTest)

    qt_add_executable(BoardTest
        tests/BoardTest.cpp
        src/layout/MasonrySourceBase.h
        src/platform/HdrDisplayMonitor.h
        src/platform/HdrDisplayMonitor.cpp
        src/controllers/AppShellController.h
        src/controllers/AppShellController.cpp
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
        src/controllers/BoardController.h
        src/controllers/BoardController.cpp
        src/controllers/BoardControllerOps.cpp
        src/controllers/BoardControllerGeo.cpp
        src/controllers/BoardControllerStyle.cpp
    )
    target_include_directories(BoardTest PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}/src")
    target_link_libraries(BoardTest PRIVATE Qt6::Core Qt6::Gui Qt6::Quick Qt6::Test miaopic_providers)
    if(MSVC)
        target_compile_options(BoardTest PRIVATE /W4 /utf-8)
    endif()
    add_custom_command(TARGET BoardTest POST_BUILD
        COMMAND "${CMAKE_COMMAND}" -E copy_if_different "${MIAOPIC_FFI_DLL}" "$<TARGET_FILE_DIR:BoardTest>"
    )
    add_test(NAME BoardTest COMMAND BoardTest)

    qt_add_executable(PluginTest
        tests/PluginTest.cpp
        src/layout/MasonrySourceBase.h
        src/platform/HdrDisplayMonitor.h
        src/platform/HdrDisplayMonitor.cpp
        src/controllers/AppShellController.h
        src/controllers/AppShellController.cpp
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
        src/controllers/PluginController.h
        src/controllers/PluginController.cpp
        src/controllers/PluginControllerOps.cpp
        src/controllers/PluginControllerImport.cpp
    )
    target_include_directories(PluginTest PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}/src")
    target_link_libraries(PluginTest PRIVATE Qt6::Core Qt6::Gui Qt6::Quick Qt6::Test miaopic_providers)
    if(MSVC)
        target_compile_options(PluginTest PRIVATE /W4 /utf-8)
    endif()
    add_custom_command(TARGET PluginTest POST_BUILD
        COMMAND "${CMAKE_COMMAND}" -E copy_if_different "${MIAOPIC_FFI_DLL}" "$<TARGET_FILE_DIR:PluginTest>"
        COMMAND "${CMAKE_COMMAND}" -E copy_if_different "${MIAOPIC_PLUGIN_SIDECAR}" "$<TARGET_FILE_DIR:PluginTest>"
    )
    add_test(NAME PluginTest COMMAND PluginTest)

    qt_add_executable(SyncLibraryTest
        tests/SyncLibraryTest.cpp
        src/layout/MasonrySourceBase.h
        src/platform/HdrDisplayMonitor.h
        src/platform/HdrDisplayMonitor.cpp
        src/controllers/AppShellController.h
        src/controllers/AppShellController.cpp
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
        src/controllers/BoardController.h
        src/controllers/BoardController.cpp
        src/controllers/BoardControllerOps.cpp
        src/controllers/BoardControllerGeo.cpp
        src/controllers/BoardControllerStyle.cpp
        src/controllers/SyncController.h
        src/controllers/SyncController.cpp
        src/controllers/SyncControllerOps.cpp
    )
    target_include_directories(SyncLibraryTest PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}/src")
    target_link_libraries(SyncLibraryTest PRIVATE Qt6::Core Qt6::Gui Qt6::Quick Qt6::Test miaopic_providers)
    if(MSVC)
        target_compile_options(SyncLibraryTest PRIVATE /W4 /utf-8)
    endif()
    add_custom_command(TARGET SyncLibraryTest POST_BUILD
        COMMAND "${CMAKE_COMMAND}" -E copy_if_different "${MIAOPIC_FFI_DLL}" "$<TARGET_FILE_DIR:SyncLibraryTest>"
    )
    add_test(NAME SyncLibraryTest COMMAND SyncLibraryTest)

    qt_add_executable(AssetContextTest
        tests/AssetContextTest.cpp
        src/layout/MasonrySourceBase.h
        src/platform/HdrDisplayMonitor.h
        src/platform/HdrDisplayMonitor.cpp
        src/controllers/AppShellController.h
        src/controllers/AppShellController.cpp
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
        src/controllers/BoardController.h
        src/controllers/BoardController.cpp
        src/controllers/BoardControllerOps.cpp
        src/controllers/BoardControllerGeo.cpp
        src/controllers/BoardControllerStyle.cpp
        src/controllers/PluginController.h
        src/controllers/PluginController.cpp
        src/controllers/PluginControllerOps.cpp
        src/controllers/PluginControllerImport.cpp
        src/controllers/AssetContextController.h
        src/controllers/AssetContextController.cpp
        src/controllers/AssetContextControllerOps.cpp
        src/controllers/StudioController.h
        src/controllers/StudioController.cpp
    )
    target_include_directories(AssetContextTest PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}/src")
    target_link_libraries(AssetContextTest PRIVATE Qt6::Core Qt6::Gui Qt6::Quick Qt6::Test miaopic_providers)
    if(MSVC)
        target_compile_options(AssetContextTest PRIVATE /W4 /utf-8)
    endif()
    add_custom_command(TARGET AssetContextTest POST_BUILD
        COMMAND "${CMAKE_COMMAND}" -E copy_if_different "${MIAOPIC_FFI_DLL}" "$<TARGET_FILE_DIR:AssetContextTest>"
        COMMAND "${CMAKE_COMMAND}" -E copy_if_different "${MIAOPIC_PLUGIN_SIDECAR}" "$<TARGET_FILE_DIR:AssetContextTest>"
    )
    add_test(NAME AssetContextTest COMMAND AssetContextTest)

    if(WIN32)
        set_tests_properties(BridgeTest LayoutBenchmarkTest PROPERTIES
            ENVIRONMENT_MODIFICATION "PATH=path_list_prepend:${_qt_bin_dir}"
        )
        set_tests_properties(MediaProviderTest AppShellTest LibraryImportTest OrganizeTest SearchSmartFolderTest LightboxTransferTest BoardTest PluginTest SyncLibraryTest AssetContextTest PROPERTIES
            ENVIRONMENT "QT_QPA_PLATFORM=offscreen"
            ENVIRONMENT_MODIFICATION "PATH=path_list_prepend:${_qt_bin_dir}"
        )
    endif()
endif()
