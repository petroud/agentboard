// launcher.test.js loads this file first, so that Node reports a platform for which we have no binary.
Object.defineProperty(process, 'platform', { value: 'sunos' });
