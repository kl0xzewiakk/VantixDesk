'use strict';
pd.on('overlay', (text) => { document.querySelector('#text').textContent = text; });
document.querySelector('#stop').addEventListener('click', () => pd.send('overlay-stop'));
