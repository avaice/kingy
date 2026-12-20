// 補完の候補
const list = (s: string): string[] => s.split(" ");

export const JS_WORDS = list(
  "async await break case catch class const continue debugger default delete do else export extends false finally for function if import in instanceof let new null of return static super switch this throw true try typeof undefined var void while yield "
  + "Array ArrayBuffer BigInt Boolean Date Error JSON Map Math Number Object Promise Proxy Reflect RegExp Set String Symbol TypeError Uint8Array WeakMap WeakSet "
  + "console document window globalThis navigator location localStorage fetch setTimeout setInterval clearTimeout clearInterval requestAnimationFrame cancelAnimationFrame queueMicrotask structuredClone parseInt parseFloat isNaN encodeURIComponent decodeURIComponent "
  + "addEventListener removeEventListener dispatchEvent querySelector querySelectorAll getElementById getElementsByClassName getElementsByTagName createElement createTextNode "
  + "appendChild append prepend remove replaceChildren replaceWith insertBefore cloneNode contains closest matches getAttribute setAttribute removeAttribute hasAttribute toggleAttribute "
  + "classList className dataset style textContent innerHTML outerHTML children firstElementChild lastElementChild parentElement nextElementSibling previousElementSibling "
  + "getBoundingClientRect scrollIntoView focus blur click preventDefault stopPropagation target currentTarget "
  + "length push pop shift unshift slice splice concat join map filter reduce forEach find findIndex includes indexOf lastIndexOf some every sort reverse flat flatMap fill keys values entries from isArray "
  + "split trim trimStart trimEnd startsWith endsWith replace replaceAll toLowerCase toUpperCase padStart padEnd repeat charAt charCodeAt codePointAt fromCharCode toString toFixed "
  + "log warn error info then catch finally resolve reject all allSettled race stringify parse assign freeze floor ceil round abs min max random sqrt pow sign trunc PI");

export const TS_WORDS = list(
  "type interface enum implements declare namespace abstract readonly private public protected keyof infer is satisfies as override "
  + "string number boolean any unknown never object symbol bigint Record Partial Required Readonly Pick Omit Exclude Extract ReturnType Parameters NonNullable Awaited HTMLElement Event KeyboardEvent MouseEvent");

export const HTML_TAGS = list(
  "a abbr address article aside audio b blockquote body br button canvas caption code col colgroup data datalist dd details dialog div dl dt em fieldset figcaption figure footer form "
  + "h1 h2 h3 h4 h5 h6 head header hr html i iframe img input kbd label legend li link main mark menu meta nav noscript object ol optgroup option output p picture pre progress q "
  + "s samp script search section select slot small source span strong style sub summary sup table tbody td template textarea tfoot th thead time title tr track u ul var video wbr");

// 閉じタグのない要素
export const VOID_TAGS = new Set(list("area base br col embed hr img input link meta source track wbr"));

const GLOBAL_ATTRS = list("id class style title lang dir hidden tabindex accesskey contenteditable draggable spellcheck translate autofocus inert popover slot role is "
  + "onclick oninput onchange onkeydown onkeyup onload onsubmit onfocus onblur onmousedown onmouseup onmouseover onmouseout");

const TAG_ATTRS: Record<string, string> = {
  a: "href target rel download hreflang type referrerpolicy",
  audio: "src controls autoplay loop muted preload",
  button: "type name value disabled form popovertarget",
  form: "action method enctype target novalidate autocomplete name",
  html: "lang",
  iframe: "src srcdoc name width height allow loading referrerpolicy sandbox",
  img: "src alt width height srcset sizes loading decoding crossorigin usemap",
  input: "type name value placeholder checked disabled readonly required min max step minlength maxlength pattern autocomplete list multiple accept size form",
  label: "for",
  link: "rel href type media sizes crossorigin as",
  meta: "charset name content http-equiv",
  ol: "start reversed type",
  option: "value selected disabled label",
  script: "src type async defer crossorigin integrity nomodule",
  select: "name multiple size disabled required form",
  source: "src srcset type media sizes",
  style: "media",
  td: "colspan rowspan headers",
  th: "colspan rowspan headers scope abbr",
  textarea: "name rows cols placeholder disabled readonly required maxlength minlength wrap",
  video: "src controls autoplay loop muted poster preload width height playsinline",
};

export function htmlAttrs(tag: string): string[] {
  return [...list(TAG_ATTRS[tag] ?? "").filter(Boolean), ...GLOBAL_ATTRS];
}

export const CSS_PROPS = list(
  "align-content align-items align-self all animation animation-delay animation-direction animation-duration animation-fill-mode animation-iteration-count animation-name animation-timing-function aspect-ratio "
  + "backdrop-filter background background-attachment background-clip background-color background-image background-origin background-position background-repeat background-size "
  + "border border-bottom border-collapse border-color border-left border-radius border-right border-spacing border-style border-top border-width bottom box-shadow box-sizing "
  + "caret-color clear clip-path color column-gap columns content cursor direction display filter flex flex-basis flex-direction flex-flow flex-grow flex-shrink flex-wrap float "
  + "font font-family font-size font-style font-variant font-weight gap grid grid-area grid-column grid-row grid-template-areas grid-template-columns grid-template-rows height "
  + "inset justify-content justify-items justify-self left letter-spacing line-height list-style margin margin-bottom margin-left margin-right margin-top max-height max-width min-height min-width "
  + "mix-blend-mode object-fit object-position opacity order outline outline-offset overflow overflow-wrap overflow-x overflow-y padding padding-bottom padding-left padding-right padding-top "
  + "place-items pointer-events position resize right row-gap tab-size text-align text-decoration text-indent text-overflow text-shadow text-transform top transform transform-origin "
  + "transition transition-delay transition-duration transition-property transition-timing-function user-select vertical-align visibility white-space width word-break word-spacing z-index");

const CSS_COMMON = list("inherit initial unset revert none auto");

const CSS_VALUES: Record<string, string> = {
  display: "block inline inline-block flex inline-flex grid inline-grid contents table table-row table-cell list-item flow-root",
  position: "static relative absolute fixed sticky",
  overflow: "visible hidden clip scroll auto",
  "overflow-x": "visible hidden clip scroll auto",
  "overflow-y": "visible hidden clip scroll auto",
  "flex-direction": "row row-reverse column column-reverse",
  "flex-wrap": "nowrap wrap wrap-reverse",
  "justify-content": "start end center flex-start flex-end space-between space-around space-evenly stretch",
  "align-items": "start end center flex-start flex-end baseline stretch",
  "align-self": "start end center flex-start flex-end baseline stretch",
  "align-content": "start end center flex-start flex-end space-between space-around stretch",
  "text-align": "left right center justify start end",
  "font-weight": "normal bold bolder lighter 100 200 300 400 500 600 700 800 900",
  "font-style": "normal italic oblique",
  "white-space": "normal nowrap pre pre-wrap pre-line break-spaces",
  "box-sizing": "content-box border-box",
  cursor: "default pointer text move wait help crosshair not-allowed grab grabbing progress col-resize row-resize",
  visibility: "visible hidden collapse",
  "border-style": "solid dashed dotted double groove ridge inset outset hidden",
  "text-decoration": "underline overline line-through",
  "text-transform": "uppercase lowercase capitalize",
  "user-select": "text all contain",
  "pointer-events": "visiblePainted all",
  "object-fit": "contain cover fill scale-down",
  "word-break": "normal break-all keep-all break-word",
  "vertical-align": "baseline top middle bottom text-top text-bottom sub super",
  float: "left right inline-start inline-end",
  clear: "left right both",
  resize: "both horizontal vertical",
};

const CSS_ANY_VALUES = list("transparent currentcolor black white red green blue gray var calc min max clamp rgb hsl url linear-gradient radial-gradient solid");

export function cssValues(prop: string): string[] {
  return [...list(CSS_VALUES[prop] ?? "").filter(Boolean), ...CSS_COMMON, ...CSS_ANY_VALUES];
}
