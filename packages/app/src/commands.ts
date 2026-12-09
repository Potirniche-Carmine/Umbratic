/** What the message box offers when a draft starts with `/`: a command of Umbratic's own, which the engine takes off
 * the message before the agent reads it. */
export type Command = {name: string; hint: string};

/** Brings the summary of the chat from before the model was switched: `handoff::CONTEXT_COMMAND` in the engine, which
 * takes it on a Direct workstream. */
export const CONTEXT = '/context';

export const COMMANDS: Command[] = [{name: CONTEXT, hint: 'Bring the chat'}];

/** A draft that is so far only an unfinished `/name`: what follows the `/`. */
const COMMANDING = /^\s*\/([a-z]*)$/;

/** The commands a draft that is only an unfinished `/name` could still become. None for any other draft. */
export function commandsFor(draft: string): Command[] {
  const typed = COMMANDING.exec(draft)?.[1];
  return typed === undefined ? [] : COMMANDS.filter(command => command.name.startsWith(`/${typed}`));
}

/** A message that opens with a command, as the chat shows it: the command as a chip, and what follows it. Null for
 * any other message. */
export function commanded(body: string): {command: string; rest: string} | null {
  const text = body.trimStart();
  const command = COMMANDS.find(item => text.startsWith(item.name) && (text.length === item.name.length || /\s/.test(text[item.name.length])));
  return command ? {command: command.name, rest: text.slice(command.name.length).trimStart()} : null;
}
