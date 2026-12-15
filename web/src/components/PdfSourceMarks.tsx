import { useEffect, useRef, useState } from "react";
import { resolveSourceMarks, type SourceMark } from "../lib/sourceGeometry";

export function PdfSourceMarks({ marks, page, width, height, text }: { marks: SourceMark[]; page: number; width: number; height: number; text: string }) {
  const overlay = useRef<HTMLDivElement>(null);
  const [resolved, setResolved] = useState<SourceMark[]>([]);
  useEffect(() => {
    const host = overlay.current?.parentElement?.querySelector<HTMLElement>(".pdf-text-layer-host") ?? null;
    let frame = 0;
    const update = () => {
      cancelAnimationFrame(frame);
      frame = requestAnimationFrame(() => setResolved(resolveSourceMarks(marks.filter((mark) => mark.page === page && mark.kind !== "line-number"), host, width, height, text)));
    };
    update();
    // PDF.js installs and scales its text layer asynchronously. Watch only the
    // source layer, so updating the highlight overlay cannot retrigger itself.
    const observer = new MutationObserver(update);
    const resize = new ResizeObserver(update);
    if (host !== null) {
      observer.observe(host, { subtree: true, childList: true, characterData: true, attributes: true, attributeFilter: ["style", "data-text-ready"] });
      resize.observe(host);
    }
    return () => { cancelAnimationFrame(frame); observer.disconnect(); resize.disconnect(); };
  }, [marks, page, width, height, text]);
  const bounds = { x_min: 0, y_min: 0, x_max: width, y_max: height };
  return <div ref={overlay} className="pdf-source-marks" aria-hidden="true">{resolved.map((mark, index) => {
    const left = Math.max(mark.rect.x_min, bounds.x_min); const right = Math.min(mark.rect.x_max, bounds.x_max);
    const top = Math.max(mark.rect.y_min, bounds.y_min); const bottom = Math.min(mark.rect.y_max, bounds.y_max);
    if (right <= left || bottom <= top) return null;
    return <span key={index} data-source-offset={mark.start} data-source-end={mark.end} data-geometry={mark.geometry} className={`pdf-source-mark is-${mark.kind}`} style={{ left: `${100 * (left - bounds.x_min) / (bounds.x_max - bounds.x_min)}%`, top: `${100 * (top - bounds.y_min) / (bounds.y_max - bounds.y_min)}%`, width: `${100 * (right - left) / (bounds.x_max - bounds.x_min)}%`, height: `${100 * (bottom - top) / (bounds.y_max - bounds.y_min)}%` }} />;
  })}</div>;
}


/** Numbers live outside the clipped PDF surface, so the page window cannot hide them. */
export function PdfSourceLineNumbers({ marks, page, width, height }: { marks: SourceMark[]; page: number; width: number; height: number }) {
  const overlay = useRef<HTMLDivElement>(null);
  const [positions, setPositions] = useState<{ mark: SourceMark; left: number; top: number; fontSize: number }[]>([]);
  useEffect(() => {
    const frame = overlay.current?.parentElement;
    const surface = frame?.querySelector<HTMLElement>(".pdf-page-surface");
    const window = frame?.querySelector<HTMLElement>(".pdf-page-window");
    if (frame == null || surface == null || window == null) return;
    let scheduled = 0;
    const update = () => {
      cancelAnimationFrame(scheduled);
      scheduled = requestAnimationFrame(() => {
        const origin = frame.getBoundingClientRect(), box = surface.getBoundingClientRect(), clip = window.getBoundingClientRect();
        const sx = box.width / width, sy = box.height / height;
        setPositions(marks.filter(mark => mark.page === page && mark.kind === "line-number").flatMap(mark => {
          if (mark.rect.x_max <= 0 || mark.rect.x_min >= width || mark.rect.y_max <= 0 || mark.rect.y_min >= height) return [];
          const left = Math.max(clip.left, box.left + (mark.gutterX ?? mark.rect.x_min)*sx);
          const top = Math.max(clip.top, box.top + Math.max(0,mark.rect.y_min)*sy);
          const bottom = box.top + Math.min(height,mark.rect.y_max)*sy;
          if (left >= clip.right || top >= clip.bottom || bottom <= clip.top || box.width === 0) return [];
          return [{mark,left:left-origin.left,top:top-origin.top,fontSize:Math.min(9, Math.max(6, (mark.rect.y_max-mark.rect.y_min)*sy*.78))}];
        }));
      });
    };
    update();
    const resize = new ResizeObserver(update); resize.observe(surface); resize.observe(window);
    const observer = new MutationObserver(update);
    observer.observe(surface, {attributes:true,attributeFilter:["style"]});
    return () => {cancelAnimationFrame(scheduled);resize.disconnect();observer.disconnect();};
  }, [marks,page,width,height]);
  return <div ref={overlay} className="pdf-source-line-numbers" aria-hidden="true">{positions.map(({mark,left,top,fontSize}) => <span key={mark.group} className={`pdf-source-line-number${mark.active ? " is-active" : ""}`} data-line-number={mark.group} data-source-offset={mark.start} style={{left,top,fontSize}}>{mark.label}</span>)}</div>;
}
