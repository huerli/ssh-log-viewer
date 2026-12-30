import React, { useCallback, useEffect, useId, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import './SerialPortPicker.css';

export type SerialPickerOption = {
  value: string;
  label: string;
  detail?: string;
  online: boolean;
  tag?: string;
};

export type SerialPickerGroup = {
  label: string;
  options: SerialPickerOption[];
};

type Props = {
  ariaLabel: string;
  placeholder: string;
  value: string;
  triggerLabel?: string;
  triggerOnline?: boolean;
  triggerMuted?: boolean;
  groups: SerialPickerGroup[];
  emptyText?: string;
  disabled?: boolean;
  onChange(value: string): void;
};

export function SerialPortPicker({
  ariaLabel,
  placeholder,
  value,
  triggerLabel,
  triggerOnline,
  triggerMuted = false,
  groups,
  emptyText = '未检测到串口，接入设备后将自动显示',
  disabled = false,
  onChange,
}: Props) {
  const listId = useId();
  const rootRef = useRef<HTMLDivElement>(null);
  const triggerRef = useRef<HTMLButtonElement>(null);
  const menuRef = useRef<HTMLDivElement>(null);
  const [open, setOpen] = useState(false);
  const [activeIndex, setActiveIndex] = useState(-1);
  const [style, setStyle] = useState<React.CSSProperties>({});

  const visibleGroups = useMemo(
    () => groups.filter(group => group.options.length > 0),
    [groups],
  );
  const flat = useMemo(
    () => visibleGroups.flatMap(group => group.options),
    [visibleGroups],
  );

  const selectedOption = flat.find(item => item.value === value);
  const displayText = triggerLabel ?? selectedOption?.label ?? placeholder;
  const displayOnline = triggerOnline ?? selectedOption?.online;
  const showPlaceholder = !triggerLabel && !selectedOption;

  const updatePosition = useCallback(() => {
    const trigger = triggerRef.current;
    if (!trigger) return;
    const rect = trigger.getBoundingClientRect();
    if (rect.width === 0 && rect.height === 0) return;
    const gap = 4;
    const margin = 8;
    const below = window.innerHeight - rect.bottom - margin;
    const above = rect.top - margin;
    const flipUp = below < 180 && above > below;
    const maxHeight = Math.max(96, Math.min(300, (flipUp ? above : below) - gap));
    const width = Math.min(Math.max(rect.width, 220), window.innerWidth - margin * 2);
    const left = Math.max(margin, Math.min(rect.left, window.innerWidth - width - margin));
    setStyle({
      position: 'fixed',
      left,
      width,
      maxHeight,
      ...(flipUp ? { bottom: window.innerHeight - rect.top + gap } : { top: rect.bottom + gap }),
    });
  }, []);

  useLayoutEffect(() => {
    if (!open) return;
    updatePosition();
    const index = flat.findIndex(item => item.value === value);
    setActiveIndex(index >= 0 ? index : flat.length ? 0 : -1);
  }, [open, updatePosition]);

  useEffect(() => {
    if (!open) return;
    if (activeIndex >= flat.length) setActiveIndex(flat.length - 1);
  }, [open, flat.length, activeIndex]);

  useEffect(() => {
    if (!open) return;
    const handlePointerDown = (event: PointerEvent) => {
      const target = event.target as Node | null;
      if (rootRef.current?.contains(target) || menuRef.current?.contains(target)) return;
      setOpen(false);
    };
    const handleScrollOrResize = (event: Event) => {
      if (event.type === 'scroll' && menuRef.current?.contains(event.target as Node | null)) return;
      updatePosition();
    };
    const handleBlur = () => setOpen(false);
    document.addEventListener('pointerdown', handlePointerDown);
    window.addEventListener('resize', handleScrollOrResize);
    window.addEventListener('scroll', handleScrollOrResize, true);
    window.addEventListener('blur', handleBlur);
    return () => {
      document.removeEventListener('pointerdown', handlePointerDown);
      window.removeEventListener('resize', handleScrollOrResize);
      window.removeEventListener('scroll', handleScrollOrResize, true);
      window.removeEventListener('blur', handleBlur);
    };
  }, [open, updatePosition]);

  useEffect(() => {
    if (!open || activeIndex < 0) return;
    menuRef.current?.querySelector<HTMLElement>(`[data-opt-index="${activeIndex}"]`)?.scrollIntoView({ block: 'nearest' });
  }, [open, activeIndex]);

  useEffect(() => {
    if (disabled && open) setOpen(false);
  }, [disabled, open]);

  function selectOption(option: SerialPickerOption) {
    onChange(option.value);
    setOpen(false);
    triggerRef.current?.focus();
  }

  function handleKeyDown(event: React.KeyboardEvent) {
    if (disabled) return;
    if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
      event.preventDefault();
      if (!open) {
        setOpen(true);
      } else if (flat.length) {
        const delta = event.key === 'ArrowDown' ? 1 : -1;
        setActiveIndex(current => ((current < 0 ? 0 : current) + delta + flat.length) % flat.length);
      }
    } else if (event.key === 'Home' && open && flat.length) {
      event.preventDefault();
      setActiveIndex(0);
    } else if (event.key === 'End' && open && flat.length) {
      event.preventDefault();
      setActiveIndex(flat.length - 1);
    } else if (event.key === 'Enter' || event.key === ' ') {
      event.preventDefault();
      if (open && activeIndex >= 0 && flat[activeIndex]) {
        selectOption(flat[activeIndex]);
      } else {
        setOpen(current => !current);
      }
    } else if (event.key === 'Escape' && open) {
      event.preventDefault();
      event.stopPropagation();
      setOpen(false);
      triggerRef.current?.focus();
    } else if (event.key === 'Tab' && open) {
      setOpen(false);
    }
  }

  const portalHost = triggerRef.current?.closest('dialog') ?? document.body;
  let runningIndex = 0;

  return (
    <div ref={rootRef} className="serial-picker">
      <button
        ref={triggerRef}
        type="button"
        role="combobox"
        className={`serial-picker-trigger${showPlaceholder ? ' is-placeholder' : ''}${triggerMuted ? ' is-muted' : ''}`}
        aria-label={ariaLabel}
        aria-haspopup="listbox"
        aria-expanded={open}
        aria-controls={open ? listId : undefined}
        aria-activedescendant={open && activeIndex >= 0 ? `${listId}-opt-${activeIndex}` : undefined}
        disabled={disabled}
        onClick={() => setOpen(current => !current)}
        onKeyDown={handleKeyDown}
      >
        <span className="serial-picker-value">
          {displayOnline !== undefined && (
            <i className={`serial-dot${displayOnline ? ' online' : ' offline'}`} aria-hidden="true" />
          )}
          <span className="serial-picker-label">{displayText}</span>
        </span>
        <svg className="serial-picker-chevron" viewBox="0 0 16 16" aria-hidden="true">
          <path d="M4 6l4 4 4-4" />
        </svg>
      </button>
      {open && createPortal(
        <div
          ref={menuRef}
          id={listId}
          role="listbox"
          aria-label={ariaLabel}
          className="serial-picker-menu"
          style={style}
          onMouseDown={event => event.preventDefault()}
        >
          {visibleGroups.length === 0 ? (
            <div className="serial-picker-empty" role="presentation">{emptyText}</div>
          ) : (
            visibleGroups.map(group => (
              <div key={group.label} className="serial-picker-group" role="group" aria-label={group.label}>
                <div className="serial-picker-group-title" role="presentation">
                  <span>{group.label}</span>
                  <span className="serial-picker-count">{group.options.length}</span>
                </div>
                {group.options.map(option => {
                  const idx = runningIndex++;
                  const selected = option.value === value;
                  const active = idx === activeIndex;
                  return (
                    <button
                      key={option.value}
                      id={`${listId}-opt-${idx}`}
                      data-opt-index={idx}
                      type="button"
                      role="option"
                      tabIndex={-1}
                      aria-selected={selected}
                      className={`serial-picker-option${selected ? ' is-selected' : ''}${active ? ' is-active' : ''}`}
                      onMouseEnter={() => setActiveIndex(idx)}
                      onClick={() => selectOption(option)}
                    >
                      <i className={`serial-dot${option.online ? ' online' : ' offline'}`} aria-hidden="true" />
                      <span className="serial-picker-option-body">
                        <span className="serial-picker-option-top">
                          <span className="serial-picker-option-title">{option.label}</span>
                          {option.tag && <span className="serial-picker-tag">{option.tag}</span>}
                          {selected && <span className="serial-picker-check" aria-hidden="true">✓</span>}
                        </span>
                        {option.detail && <span className="serial-picker-option-detail">{option.detail}</span>}
                      </span>
                    </button>
                  );
                })}
              </div>
            ))
          )}
        </div>,
        portalHost,
      )}
    </div>
  );
}
