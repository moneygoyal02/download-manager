import { useEffect, useState } from "react";

/**
 * Whether something has been so for longer than a time, without a break: no at first, and yes
 * once the time has passed. It is for what is said of a wait, which is not worth saying of a
 * wait that is over in a moment. One timer runs while it is so and the time has not passed,
 * and none otherwise.
 */
export function useLate(so: boolean, afterMilliseconds: number): boolean {
  const [late, setLate] = useState(false);
  // What was late is over with what it was late for.
  if (!so && late) {
    setLate(false);
  }
  useEffect(() => {
    if (!so) {
      return undefined;
    }
    const timer = setTimeout(() => {
      setLate(true);
    }, afterMilliseconds);
    return () => {
      clearTimeout(timer);
    };
  }, [so, afterMilliseconds]);
  return so && late;
}
