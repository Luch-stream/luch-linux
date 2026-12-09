// "Report a problem…": a short form (what happened, files to attach), luchd's ReportWith (one file in Downloads with
// the logs of this computer and of the receivers), then what to do with the file: show it (to drag into a chat), copy
// a description, open an issue, or, when this luchd has a report address, send it to the developers (SendReport,
// the attached files with it) and get its number to tell. The same form joins a TV's report (OpenReport, PROTOCOL.md
// 6d): its id goes with the report, and the number told is the TV's.
// Nothing is sent anywhere by itself. The dialogs and the desktop calls come from extension.js, so this runs in tests.
// SPDX-License-Identifier: GPL-3.0-or-later

export default class Reporter {
    /**
     * @param proxy  the dev.luch.Luch1 proxy (ReportWithAsync, SendReportAsync)
     * @param ui     {form(join, before): Promise<{text, hide, files, pick} | null> (`pick`: the person asked to attach
     *               files, the form is closed meanwhile), pick(): Promise<[path] | null> (null: the extension went), busy(on), done(report, [[label,
     *               callback], ...]) → view {say(text, [[label, callback], ...])}, failed(error)}
     * @param desk   {showFile(path), copy(text), open(url)}
     * @param text   {reportShow, reportCopy, reportIssue, reportSend, reportSending, reportSent(number),
     *               reportSentNoFile(number, names), reportNotSent(error), reportCopyNumber}
     */
    constructor(proxy, ui, desk, text) {
        Object.assign(this, {proxy, ui, desk, text});
        this.running = false;
        this.sending = false;
    }

    /**
     * The whole of it, from the form; a second press while a report is collected does nothing. `join`: {report, name}
     * of a TV's report this one joins.
     */
    async run(join = null) {
        if (this.running) {
            if (join)
                console.warn(`luch: ${join.name} is reporting a problem (${join.report}), but a report is being made here`);
            return;
        }
        this.running = true;
        try {
            let answer = await this.ui.form(join, null);
            while (answer?.pick) {
                const more = await this.ui.pick();
                if (more === null)
                    return; // the extension went meanwhile
                const files = [...(answer.files ?? []), ...more.filter(f => !(answer.files ?? []).includes(f))];
                answer = await this.ui.form(join, {...answer, files, pick: false});
            }
            if (!answer)
                return;
            this.ui.busy(true);
            const options = {files: answer.files ?? []};
            if (join?.report)
                options.report = join.report;
            const [json] = await this.proxy.ReportWithAsync(answer.text.trim(), !answer.hide, JSON.stringify(options));
            const r = JSON.parse(json);
            const view = this.ui.done(r, this._actions(r, () => view));
        } catch (e) {
            this.ui.failed(e);
        } finally {
            this.running = false;
            this.ui.busy(false);
        }
    }

    /** The file's ways out; Send only when luchd can send (it says so in the report). */
    _actions(r, view) {
        const ways = [
            [this.text.reportShow, () => this.desk.showFile(r.path)],
            [this.text.reportCopy, () => this.desk.copy(r.description)],
            [this.text.reportIssue, () => this.desk.open(r.issue)],
        ];
        if (r.can_send)
            ways.push([this.text.reportSend, () => this.send(r, view())]);
        return ways;
    }

    /** Sends the report shown in `view`: "Sending…", then its number with Copy, or why not with the file's ways. */
    async send(r, view) {
        if (this.sending)
            return;
        this.sending = true;
        view.say(this.text.reportSending, []);
        try {
            const [json] = await this.proxy.SendReportAsync(r.path);
            const s = JSON.parse(json);
            const notSent = s.not_sent ?? [];
            view.say(notSent.length ? this.text.reportSentNoFile(s.number, notSent) : this.text.reportSent(s.number),
                [[this.text.reportCopyNumber, () => this.desk.copy(s.number)]]);
        } catch (e) {
            view.say(this.text.reportNotSent(e), this._actions(r, () => view));
        } finally {
            this.sending = false;
        }
    }
}
