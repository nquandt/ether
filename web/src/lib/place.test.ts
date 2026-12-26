import { describe, expect, it } from 'vitest';
import { firstBelow, MAX_PLACES, PlacesInThreads, scrollBy, spotOn, type Place } from './place';

describe('a spot on an element', () => {
  it('stays when the element gets another height', () => {
    // 300 px of a text of 600 px are above the edge at 50.
    const at = spotOn({ top: -250, height: 600 }, 50);
    expect(at).toEqual({ part: 0.5, gap: 0 });
    // Narrower: the text has 900 px. Its middle must be at the edge.
    expect(scrollBy({ top: -250, height: 900 }, 50, at)).toBe(150);
  });

  it('keeps the space over an element that starts below the edge', () => {
    const at = spotOn({ top: 62, height: 100 }, 50);
    expect(at).toEqual({ part: 0, gap: 12 });
    expect(scrollBy({ top: 400, height: 180 }, 50, at)).toBe(338);
    expect(scrollBy({ top: 62, height: 180 }, 50, at)).toBe(0);
  });

  it('counts from the end of an element that is above the edge', () => {
    const at = spotOn({ top: -100, height: 120 }, 50);
    expect(at).toEqual({ part: 1, gap: -30 });
    expect(scrollBy({ top: -100, height: 200 }, 50, at)).toBe(80);
    // An empty element is no division by zero.
    expect(spotOn({ top: 10, height: 0 }, 50)).toEqual({ part: 1, gap: -40 });
  });
});

describe('firstBelow', () => {
  const bottoms = [100, 200, 300, 400];
  const at = (edge: number) => firstBelow(bottoms.length, (i) => bottoms[i]!, edge);
  it('finds the element at the edge', () => {
    expect(at(0)).toBe(0);
    expect(at(150)).toBe(1);
    expect(at(200)).toBe(2);
    expect(at(399)).toBe(3);
  });
  it('is -1 when all is above, and for no elements', () => {
    expect(at(400)).toBe(-1);
    expect(firstBelow(0, () => 0, 0)).toBe(-1);
  });
});

describe('the places of a tab', () => {
  const store = (kept: Record<string, string> = {}) => ({
    getItem: (k: string) => kept[k] ?? null,
    setItem: (k: string, v: string) => void (kept[k] = v),
  });
  const here: Place = { end: false, top: 120, anchor: { item: 'm:1', path: [0, 2], part: 0.25, gap: 0 } };

  it('come back after a reload', () => {
    const s = store();
    const p = new PlacesInThreads(() => s);
    p.set('t1:a', here);
    p.set('t1:b', { end: true });
    p.save();
    const again = new PlacesInThreads(() => s);
    expect(again.get('t1:a')).toEqual(here);
    expect(again.get('t1:b')).toEqual({ end: true });
    // A new visit of the same thread has its own entry: no place.
    expect(again.get('t1:c')).toBeUndefined();
  });

  it('are not without end: the oldest go', () => {
    const p = new PlacesInThreads(() => store());
    p.set('first', here);
    p.set('second', here);
    p.set('first', { end: true });
    for (let i = 0; i < MAX_PLACES - 1; i++) p.set(`k${i}`, here);
    expect(p.get('second')).toBeUndefined();
    expect(p.get('first')).toEqual({ end: true });
  });

  it('leave out what is not a place', () => {
    const kept = JSON.stringify([['a', { top: 'x' }], ['b', null], 'c', ['d', { end: false, top: 5, anchor: { item: 1 } }]]);
    const p = new PlacesInThreads(() => store({ 'ether-places-in-threads': kept }));
    expect(p.get('a')).toBeUndefined();
    expect(p.get('b')).toBeUndefined();
    expect(p.get('d')).toEqual({ end: false, top: 5, anchor: null });
    expect(new PlacesInThreads(() => store({ 'ether-places-in-threads': '{' })).get('a')).toBeUndefined();
  });

  it('do not break a browser that keeps nothing', () => {
    const p = new PlacesInThreads(() => {
      throw new Error('denied');
    });
    p.set('a', here);
    expect(() => p.save()).not.toThrow();
    expect(p.get('a')).toEqual(here);
  });
});
