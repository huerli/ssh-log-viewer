import { useId, useLayoutEffect, useRef, useState } from 'react';
import type { KeyboardEvent } from 'react';
import { createPortal } from 'react-dom';

type Option = { value: string; label: string };

export function CommandSelect({ label, value, placeholder, options, onChange }: {
  label: string; value: string; placeholder?: string; options: Option[]; onChange(value: string): void;
}) {
  const id = useId();
  const trigger = useRef<HTMLButtonElement>(null);
  const popup = useRef<HTMLDivElement>(null);
  const [active, setActive] = useState<number | null>(null);
  const selected = options.findIndex(option => option.value === value);
  const open = active !== null;

  useLayoutEffect(() => {
    if (!open) return;
    const button = trigger.current!;
    const list = popup.current!;
    const position = () => {
      const rect = button.getBoundingClientRect();
      const edge = 6;
      const gap = 4;
      const height = document.documentElement.clientHeight;
      const width = document.documentElement.clientWidth;
      if (rect.bottom <= 0 || rect.top >= height || rect.right <= 0 || rect.left >= width) {
        setActive(null);
        return;
      }
      const below = height - rect.bottom - gap - edge;
      const above = rect.top - gap - edge;
      const desiredHeight = Math.min(260, list.scrollHeight + 2);
      const upward = below < desiredHeight && above > below;
      const popupWidth = Math.min(rect.width, Math.max(0, width - 2 * edge));
      Object.assign(list.style, {
        left: `${Math.max(edge, Math.min(rect.left, width - popupWidth - edge))}px`,
        width: `${popupWidth}px`,
        top: upward ? 'auto' : `${rect.bottom + gap}px`,
        bottom: upward ? `${height - rect.top + gap}px` : 'auto',
        maxHeight: `${Math.max(0, Math.min(260, upward ? above : below))}px`,
      });
    };
    const dismissOutside = (event: Event) => {
      if (event.target instanceof Node && !button.contains(event.target) && !list.contains(event.target)) {
        setActive(null);
      }
    };
    position();
    window.addEventListener('resize', position);
    window.addEventListener('scroll', position, true);
    document.addEventListener('pointerdown', dismissOutside);
    document.addEventListener('focusin', dismissOutside);
    return () => {
      window.removeEventListener('resize', position);
      window.removeEventListener('scroll', position, true);
      document.removeEventListener('pointerdown', dismissOutside);
      document.removeEventListener('focusin', dismissOutside);
    };
  }, [open, options.length]);

  useLayoutEffect(() => {
    if (active === null) return;
    const list = popup.current;
    const row = list?.children.item(active) as HTMLElement | null;
    if (!list || !row) return;
    if (row.offsetTop < list.scrollTop) list.scrollTop = row.offsetTop;
    else if (row.offsetTop + row.offsetHeight > list.scrollTop + list.clientHeight) {
      list.scrollTop = row.offsetTop + row.offsetHeight - list.clientHeight;
    }
  }, [active]);

  function choose(index: number) {
    setActive(null);
    const option = options[index];
    if (option && option.value !== value) onChange(option.value);
  }

  function handleKey(event: KeyboardEvent<HTMLButtonElement>) {
    const { key } = event;
    if (key === 'Tab') {
      setActive(null);
      return;
    }
    if (key === 'Escape' && open) setActive(null);
    else if ((key === 'Enter' || key === ' ') && active !== null) choose(active);
    else if (key === 'ArrowDown' || key === 'ArrowUp') {
      setActive(active === null
        ? (selected < 0 && key === 'ArrowUp' ? options.length - 1 : Math.max(0, selected))
        : Math.max(0, Math.min(options.length - 1, active + (key === 'ArrowDown' ? 1 : -1))));
    } else if (key === 'Home' || key === 'End') setActive(key === 'Home' ? 0 : options.length - 1);
    else if (key.length === 1 && key !== ' ' && !event.ctrlKey && !event.metaKey && !event.altKey) {
      const start = (active ?? selected) + 1;
      const ordered = [...options.slice(start), ...options.slice(0, start)];
      const index = ordered.findIndex(option => option.label.toLocaleLowerCase().startsWith(key.toLocaleLowerCase()));
      if (index < 0) return;
      setActive((start + index) % options.length);
    } else return;
    event.preventDefault();
    event.stopPropagation();
  }

  const selectedLabel = options[selected]?.label || placeholder;
  return <>
    <button type="button" className="command-select" ref={trigger}
      role="combobox" aria-label={label} aria-expanded={open} aria-controls={open ? id : undefined}
      aria-activedescendant={open && options[active] ? `${id}-${active}` : undefined}
      title={selectedLabel} disabled={!options.length}
      onClick={event => {
        event.currentTarget.focus({ preventScroll: true });
        setActive(open ? null : Math.max(0, selected));
      }} onKeyDown={handleKey}>
      <span>{selectedLabel}</span>
    </button>
    {open && createPortal(
      <div className="command-select-popup" id={id} ref={popup} role="listbox" aria-label={label}>
        {options.map((option, index) => <div key={option.value} role="option" id={`${id}-${index}`}
          aria-selected={index === selected} data-active={index === active}
          onMouseDown={event => event.preventDefault()} onClick={() => choose(index)}>
          {option.label}
        </div>)}
      </div>, document.body,
    )}
  </>;
}
