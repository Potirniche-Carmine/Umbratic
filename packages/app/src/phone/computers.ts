/**
 * The computers the phone is paired with, as they are kept in the Keychain: each pairing with the name the person gave
 * it, and the one open. A phone paired before there could be several kept its one pairing alone; that reads as the
 * only computer, open.
 */
import {readPairing, type StoredPairing} from '../remote/client';
import {relayHost} from '../remote/pairing';

export type Computer = {pairing: StoredPairing; name?: string};
export type Computers = {v: 2; open: string | null; list: Computer[]};

export const NO_COMPUTERS: Computers = {v: 2, open: null, list: []};

/** What the Keychain holds, read: the list, or the single pairing of before. Anything that does not read is none. */
export function readComputers(text: string | null): Computers {
  let value: unknown;
  try { value = text ? JSON.parse(text) : null; } catch { return NO_COMPUTERS; }
  const single = readPairing(value);
  if (single) return {v: 2, open: single.pairingId, list: [{pairing: single}]};
  if (!value || typeof value !== 'object' || (value as {v?: unknown}).v !== 2) return NO_COMPUTERS;
  const kept = value as {open?: unknown; list?: unknown};
  const list: Computer[] = [];
  for (const item of Array.isArray(kept.list) ? kept.list : []) {
    const pairing = readPairing((item as {pairing?: unknown} | null)?.pairing);
    if (!pairing || list.some(other => other.pairing.pairingId === pairing.pairingId)) continue;
    const name = (item as {name?: unknown}).name;
    list.push(typeof name === 'string' && name.trim() ? {pairing, name: name.trim()} : {pairing});
  }
  const open = typeof kept.open === 'string' && list.some(item => item.pairing.pairingId === kept.open) ? kept.open : list[0]?.pairing.pairingId ?? null;
  return {v: 2, open, list};
}

/** What the person calls a computer: the name they gave it, else its own, else where it is reached. */
export function computerName(computer: Computer): string {
  return computer.name ?? computer.pairing.computerName ?? relayHost(computer.pairing.relay);
}

export function openComputer(computers: Computers): Computer | null {
  return computers.list.find(item => item.pairing.pairingId === computers.open) ?? null;
}

/** A new pairing at the end of the list, and open; one with the same id takes the place of the one before. */
export function addComputer(computers: Computers, pairing: StoredPairing): Computers {
  const at = computers.list.findIndex(item => item.pairing.pairingId === pairing.pairingId);
  const list = at < 0 ? [...computers.list, {pairing}] : computers.list.map((item, index) => (index === at ? {...item, pairing} : item));
  return {...computers, open: pairing.pairingId, list};
}

/** What the link learned of a pairing (its computer's name and key), kept; a pairing no longer listed stays out. */
export function updateComputer(computers: Computers, pairing: StoredPairing): Computers {
  if (!computers.list.some(item => item.pairing.pairingId === pairing.pairingId)) return computers;
  return {...computers, list: computers.list.map(item => (item.pairing.pairingId === pairing.pairingId ? {...item, pairing} : item))};
}

export function switchComputer(computers: Computers, id: string): Computers {
  return computers.list.some(item => item.pairing.pairingId === id) ? {...computers, open: id} : computers;
}

/** An empty name gives the computer back its own. */
export function renameComputer(computers: Computers, id: string, name: string): Computers {
  const trimmed = name.trim().slice(0, 60);
  return {...computers, list: computers.list.map(item => {
    if (item.pairing.pairingId !== id) return item;
    return trimmed && trimmed !== (item.pairing.computerName ?? relayHost(item.pairing.relay)) ? {...item, name: trimmed} : {pairing: item.pairing};
  })};
}

/** Takes a computer off the list; when it was open, the first one left opens. */
export function removeComputer(computers: Computers, id: string): Computers {
  const list = computers.list.filter(item => item.pairing.pairingId !== id);
  const open = computers.open !== id && list.some(item => item.pairing.pairingId === computers.open) ? computers.open : list[0]?.pairing.pairingId ?? null;
  return {v: 2, open, list};
}
