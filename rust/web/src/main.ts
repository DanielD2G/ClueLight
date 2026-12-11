import { mount } from 'svelte';
import './styles/tokens.css';
// ClueHost: ClueHost's colours over Rubylight's tokens.
import './styles/cluehost-theme.css';
import './styles/base.css';
import './styles/forms.css';
import App from './App.svelte';

const target = document.getElementById('app');
if (!target) throw new Error('missing #app');
export default mount(App, { target });
