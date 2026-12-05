import {rename} from 'node:fs/promises';
import {setTimeout as delay} from 'node:timers/promises';

// Windows can briefly deny a directory rename while a scanner holds a handle.
// Keep the completed notice tree and retry; do not hide persistent failures.
export async function renameNoticeOutput(source, destination, operations = {rename, delay}) {
  for (let attempt = 0; ; attempt++) {
    try {
      await operations.rename(source, destination);
      return;
    } catch (error) {
      if (!['EPERM', 'EACCES', 'EBUSY'].includes(error.code) || attempt === 10) throw error;
      await operations.delay(100 * (attempt + 1));
    }
  }
}
