// 页头右边的搜索（截图库、剪贴板、识字记录、翻译记录共用）：平时收成一个放大镜，点了才展开；
// 没字又移开焦点就收回去。样式是 main.css 里的 .lib-bar__search。

import { Search } from 'lucide-react';
import { useRef, useState } from 'react';

import { IconButton, SearchField } from '@/ui/controls';
import { Tooltip } from '@/ui/overlays';

export function PageSearch({ value, onChange, placeholder }: { value: string; onChange: (v: string) => void; placeholder: string }) {
  const [open, setOpen] = useState(false);
  const input = useRef<HTMLInputElement>(null);
  /** 按 Esc 收起来的：焦点还给放大镜，不然键盘用户的焦点就丢了 */
  const refocus = useRef(false);

  if (open || value) {
    return (
      <SearchField
        ref={input}
        autoFocus
        className="lib-bar__search"
        value={value}
        onChange={(v) => {
          // 点叉清空时焦点已经离开输入框，不还回来的话，没字又没焦点，搜索框会当场收掉，也没法接着打
          if (!v) input.current?.focus();
          onChange(v);
        }}
        placeholder={placeholder}
        // 有字时失焦不收；再点回来把字删光，这时还在输入，也不能收
        onFocus={() => setOpen(true)}
        onBlur={() => setOpen(false)}
        onKeyDown={(e) => {
          // 输入法组字时的 Esc 是取消组字，不是关搜索
          if (e.key !== 'Escape' || e.nativeEvent.isComposing) return;
          e.stopPropagation();
          refocus.current = true;
          onChange('');
          setOpen(false);
        }}
      />
    );
  }
  return (
    <Tooltip content={placeholder}>
      <IconButton
        icon={Search}
        size="lg"
        label={placeholder}
        autoFocus={refocus.current}
        // 这一下焦点是程序还回来的，不是人移过来的：不弹提示气泡（Tooltip 见到 defaultPrevented 就不开）
        onFocus={(e) => {
          if (refocus.current) e.preventDefault();
          refocus.current = false;
        }}
        onClick={() => setOpen(true)}
      />
    </Tooltip>
  );
}
