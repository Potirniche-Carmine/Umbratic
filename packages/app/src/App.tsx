import React, {useCallback, useEffect, useState} from 'react';
import {Centered, Guard} from './Centered';
import {Computers} from './Computers';
import {Button} from './controls';
import {DEFAULT_SETTINGS} from './defaultSettings';
import {Frame} from './Frame';
import {canRestartEngine, onEngineStopped, restartEngine, windowReady} from './host';
import {ThemeProvider} from './theme';
import {TitleBar} from './TitleBar';
import type {EngineProps} from './useEngine';

type AppProps = {engine?: EngineProps; engineError?: string; settings?: boolean};

export default function App(props: AppProps) {
  return <Guard><Interface {...props} /></Guard>;
}

/**
 * The whole interface. The host hands it the engine's address and the key of this launch; everything else comes from the
 * engine. `engineError` is the host's reason there is no engine, where it has one. `settings` is false only in the
 * website's demo, which has no Settings to open. When the engine stops, the host starts it again on the same address
 * and key, and the socket reconnects by itself; only when it keeps stopping does the window say so, with Try again.
 */
function Interface(props: AppProps) {
  const [engine, setEngine] = useState(props.engine);
  const [engineError, setEngineError] = useState(props.engineError);
  const [starting, setStarting] = useState(false);
  useEffect(() => onEngineStopped(() => {
    setEngine(undefined);
    setEngineError('It stopped each time it was started again.');
  }), []);
  const tryAgain = useCallback(() => {
    setStarting(true);
    void restartEngine().then(started => {
      setStarting(false);
      if (!started) return setEngineError('It did not start again.');
      setEngineError(undefined);
      setEngine(started as EngineProps);
    });
  }, []);
  // Uncloak the Windows host window once the initial themed React frame has committed to XAML.
  useEffect(() => {
    let second = 0;
    const first = requestAnimationFrame(() => {
      second = requestAnimationFrame(() => windowReady());
    });
    return () => {
      cancelAnimationFrame(first);
      if (second) cancelAnimationFrame(second);
    };
  }, []);
  if (!engine) {
    return <ThemeProvider theme={DEFAULT_SETTINGS.theme}><Frame>
      <TitleBar crumbs={[]} />
      <Centered detail={engineError} action={canRestartEngine
        ? <Button label={starting ? 'Starting…' : 'Try again'} labels={['Try again', 'Starting…']} onPress={tryAgain} disabled={starting} />
        : null}>The Umbratic engine did not start.</Centered>
    </Frame></ThemeProvider>;
  }
  return <Computers engine={engine} hasSettings={props.settings !== false} />;
}
