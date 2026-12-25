import { AppIcon } from '@/ui/AppIcon';

/**
 * 侧边栏最上面一条（主导航、设置分类共用）：能拖动窗口。
 * macOS 这个位置是系统的红黄绿灯，不写软件名；Windows 放标志和软件名（样式里按平台藏）。
 */
export function SidebarBrand() {
  return (
    <div className="sidebar__brand" data-tauri-drag-region>
      <span className="sidebar__logo">
        <AppIcon size={22} />
      </span>
      <span className="sidebar__name" data-tauri-drag-region>
        DATO OCR
      </span>
    </div>
  );
}
