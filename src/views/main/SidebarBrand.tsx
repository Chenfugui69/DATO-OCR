/**
 * 侧边栏最上面一条（主导航、设置分类共用）：能拖动窗口。
 * macOS 这个位置是系统的红黄绿灯，Windows 只放文字。
 */
export function SidebarBrand() {
  return (
    <div className="sidebar__brand" data-tauri-drag-region>
      <span className="sidebar__name cn-wordmark" data-tauri-drag-region>
        DATO OCR
      </span>
    </div>
  );
}
