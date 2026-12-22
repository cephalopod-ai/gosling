// On Windows, package managers commonly install .cmd shims. Node's native
// spawnSync cannot launch those directly. Keep arguments as separate values.
const { sync: spawnSync } = require('cross-spawn');

module.exports = function run(command, args, options = {}) {
  const result = spawnSync(command, args, { stdio: 'inherit', ...options });
  if (result.error) throw result.error;
  if (result.status !== 0) throw new Error(`${command} failed with exit code ${result.status}`);
};
