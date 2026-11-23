// A cooperative task scheduler: objects, method calls and property reads on a
// small set of shapes, the pattern of most application code.
class Packet {
	constructor(link, id, kind) {
		this.link = link;
		this.id = id;
		this.kind = kind;
		this.count = 0;
		this.data = [0, 0, 0, 0];
	}
	append(queue) {
		this.link = null;
		if (queue === null) return this;
		let next = queue;
		while (next.link !== null) next = next.link;
		next.link = this;
		return queue;
	}
}

class Task {
	constructor(scheduler, id, priority, queue) {
		this.scheduler = scheduler;
		this.id = id;
		this.priority = priority;
		this.queue = queue;
		this.held = false;
		this.waiting = queue !== null;
		this.runs = 0;
	}
	ready() {
		return !this.held && (this.queue !== null || !this.waiting);
	}
	take() {
		const packet = this.queue;
		if (packet !== null) {
			this.queue = packet.link;
			this.waiting = this.queue !== null;
		}
		return packet;
	}
	step(packet) {
		this.runs++;
		if (packet === null) return this.scheduler.wait(this);
		packet.count++;
		for (let i = 0; i < packet.data.length; i++)
			packet.data[i] = (packet.data[i] + this.id * (i + 1)) % 97;
		const target = (this.id + packet.count) % this.scheduler.tasks.length;
		return this.scheduler.send(packet, target);
	}
}

class Scheduler {
	constructor(count) {
		this.tasks = [];
		this.steps = 0;
		for (let id = 0; id < count; id++) {
			let queue = null;
			for (let p = 0; p < 3; p++) queue = new Packet(null, id, p).append(queue);
			this.tasks.push(new Task(this, id, id % 4, queue));
		}
	}
	wait(task) {
		task.waiting = true;
		return null;
	}
	send(packet, target) {
		const task = this.tasks[target];
		task.queue = packet.append(task.queue);
		task.waiting = false;
		return task;
	}
	run(limit) {
		while (this.steps < limit) {
			let ran = false;
			for (const task of this.tasks) {
				if (!task.ready()) continue;
				task.step(task.take());
				this.steps++;
				ran = true;
			}
			if (!ran) for (const task of this.tasks) task.waiting = false;
		}
		let sum = 0;
		for (const task of this.tasks) sum = (sum * 31 + task.runs) % 1000003;
		return sum;
	}
}

export function run() {
	return new Scheduler(24).run(200000);
}
