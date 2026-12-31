const {window, commands} = require('vscode');

exports.activate = ({subscriptions}) => {
  const readings = window.createOutputChannel('Readings');
  const report = window.createOutputChannel('Report', 'plaintext');
  readings.append('Station ');
  readings.appendLine('🌍');
  let count = 0;
  subscriptions.push(readings, report,
    commands.registerCommand('orbit.reading', () => {
      readings.appendLine('Sample ' + (++count));
      readings.show(true);
    }),
    commands.registerCommand('orbit.report', () => {
      report.replace('Samples collected: ' + count);
      report.show();
    }),
    commands.registerCommand('orbit.hide', () => readings.hide()),
    commands.registerCommand('orbit.dispose', () => report.dispose())
  );
};
