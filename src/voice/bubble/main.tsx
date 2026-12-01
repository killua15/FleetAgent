/** The voice bubble's own page. Not `App`: that one signs in, restores
 * terminals and starts the bridge, and a second copy would do it all twice. */

import ReactDOM from 'react-dom/client';
import '../../styles/global.css';
import { Bubble } from './Bubble';

ReactDOM.createRoot(document.getElementById('root') as HTMLElement).render(<Bubble />);
