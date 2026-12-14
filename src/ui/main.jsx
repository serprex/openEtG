import { Errored, Loading, Show } from 'solid-js';

import { appState, chatMsg, doNav, Login, setStale } from '../store.jsx';

let lastError = 0;
window.onerror = function (...args) {
	const now = Date.now();
	if (lastError + 999 < now) {
		chatMsg(args.join(', '), 'System');
		lastError = now;
	}
};

doNav(Login);
import { render } from '@solidjs/web';

import Rightpane from '../views/Rightpane.jsx';
render(() => <Rightpane />, document.getElementById('rightpane'));

import App from '../views/App.js';
render(
	() => (
		<Errored fallback={err => <div>{err().toString()}</div>}>
			<Loading fallback={<div>Loading...</div>}>
				<App />
			</Loading>
		</Errored>
	),
	document.getElementById('leftpane'),
);

render(
	() => (
		<Show when={appState.stale === 'new' || appState.stale === 'blocked'}>
			<div style="position:fixed;bottom:0;left:0;right:0;z-index:9;display:flex;gap:8px;justify-content:center;align-items:center;padding:6px;background:#124;color:#fff;font-size:14px">
				{appState.stale === 'blocked' ?
					'openEtG has been updated. Reload to start a match.'
				:	'openEtG has been updated. Reload to get the latest version.'}
				{appState.user &&
					!appState.opts.remember &&
					" You'll need to log in again."}
				<input type="button" value="Reload" onClick={() => location.reload()} />
				<input
					type="button"
					value="Later"
					onClick={() => setStale('dismissed')}
				/>
			</div>
		</Show>
	),
	document.body.appendChild(document.createElement('div')),
);

import { emit } from '../sock.jsx';
emit({ x: 'motd' });
