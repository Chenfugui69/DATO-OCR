/** 盖着的验证码里的一个星号，两步验证页和输入框旁边的小条共用。
 *  自己画：字体里的「*」有的小、有的贴着顶，几种语言里都不一样。大小和颜色由用的地方定 */
export function CodeStar() {
  return (
    <svg className="code-star" viewBox="0 0 10 10" aria-hidden>
      <path d="M5 1.2v7.6M1.71 3.1l6.58 3.8M8.29 3.1 1.71 6.9" />
    </svg>
  );
}
