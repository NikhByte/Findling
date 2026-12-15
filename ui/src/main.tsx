import { createRoot } from 'react-dom/client';
import App from './App';
import Quick from './Quick';
import './index.css';

// The quick-open window is the same page, shown small and asked for by the app.
const quick = new URLSearchParams(window.location.search).has('quick');

createRoot(document.getElementById('root')!).render(quick ? <Quick /> : <App />);
